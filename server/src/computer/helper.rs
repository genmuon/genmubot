//! Local and remote helper transport.
use super::*;

impl Hub {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            #[cfg(unix)]
            desktop_socket: None,
            #[cfg(target_os = "macos")]
            desktop_helper: None,
            remotes: Default::default(),
            waiting: Default::default(),
            controls: Default::default(),
            remote_held: AtomicBool::new(false),
            direct_controls: Default::default(),
            relay_streams: Default::default(),
            commands: Default::default(),
            device_runs: Default::default(),
            last_local_permissions: Default::default(),
            last_permission_probe: Default::default(),
        }
    }

    /// True while human takeover is active on this machine (either local primary hold
    /// or secondary remote-takeover lease).
    pub(super) fn held(&self, a: &App) -> bool {
        if self.remote_held.load(Ordering::SeqCst) {
            return true;
        }
        self.control(a, LOCAL).is_ok_and(|control| {
            let held = *control.held.borrow();
            let returning = matches!(
                *control.looked.lock().unwrap(),
                Some(ScreenLease::Returning(_))
            );
            held && !returning
        })
    }

    pub(super) fn set_remote_held(&self, held: bool) {
        self.remote_held.store(held, Ordering::SeqCst);
    }

    pub(super) fn set_direct_control(&self, id: &str, channel: direct::ControlChannel) {
        self.direct_controls
            .lock()
            .unwrap()
            .insert(id.to_owned(), channel);
    }

    pub(super) fn direct_control(&self, id: &str) -> Option<direct::ControlChannel> {
        let mut map = self.direct_controls.lock().unwrap();
        if let Some(channel) = map.get(id) {
            if !channel.is_closed() {
                return Some(channel.clone());
            }
            map.remove(id);
        }
        None
    }

    pub(super) fn clear_direct_control(&self, id: &str) {
        self.direct_controls.lock().unwrap().remove(id);
    }

    pub(super) fn create_relay_stream(
        &self,
        computer_id: &str,
    ) -> Result<
        (
            String,
            oneshot::Receiver<()>,
            mpsc::Receiver<axum::body::Bytes>,
        ),
        String,
    > {
        const MAX_SLOTS: usize = 16;
        const SLOT_TTL: Duration = Duration::from_secs(30);
        let mut raw = [0u8; 16];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut raw)
            .map_err(|_| "random".to_owned())?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut map = self.relay_streams.lock().unwrap();
        map.retain(|_, slot| slot.created.elapsed() < SLOT_TTL && !slot.ready.is_closed());
        if map.len() >= MAX_SLOTS {
            return Err("busy".into());
        }
        let (sender, receiver) = mpsc::channel(64);
        let (ready_tx, ready_rx) = oneshot::channel();
        map.insert(
            token.clone(),
            RelayStreamSlot {
                computer_id: computer_id.to_owned(),
                created: Instant::now(),
                sender,
                ready: ready_tx,
            },
        );
        Ok((token, ready_rx, receiver))
    }

    pub(super) fn take_relay_stream(
        &self,
        token: &str,
        computer_id: &str,
    ) -> Result<mpsc::Sender<axum::body::Bytes>, StatusCode> {
        const SLOT_TTL: Duration = Duration::from_secs(30);
        if token.len() < 32 || token.len() > 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(StatusCode::NOT_FOUND);
        }
        let mut map = self.relay_streams.lock().unwrap();
        map.retain(|_, slot| slot.created.elapsed() < SLOT_TTL && !slot.ready.is_closed());
        match map.get(token) {
            None => return Err(StatusCode::NOT_FOUND),
            Some(slot) if slot.computer_id != computer_id => return Err(StatusCode::FORBIDDEN),
            Some(_) => {}
        }
        let slot = map.remove(token).ok_or(StatusCode::NOT_FOUND)?;
        let _ = slot.ready.send(());
        Ok(slot.sender)
    }

    pub(super) fn remove_relay_stream(&self, token: &str) {
        self.relay_streams.lock().unwrap().remove(token);
    }
    /// Every desktop of the owner's that proved its key: id, name and whether it is taking work.
    pub fn desktops(&self) -> Vec<(String, String, bool)> {
        let remotes = self.remotes.lock().unwrap();
        let mut found: Vec<_> = remotes
            .iter()
            .filter(|(_, remote)| remote.device.is_some())
            .map(|(id, remote)| (id.clone(), remote.name.clone(), remote.work_online()))
            .collect();
        found.sort();
        found
    }
    pub fn desktop(&self, id: &str) -> Option<(String, bool)> {
        let remotes = self.remotes.lock().unwrap();
        let remote = remotes.get(id).filter(|r| r.device.is_some())?;
        Some((remote.name.clone(), remote.work_online()))
    }

    /// A desktop that also serves its owner's personal primary answers no commands
    /// (`work_computer::desktop::answering`).
    pub fn primary(&self, id: &str) -> bool {
        self.remotes
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|r| r.primary)
    }
    pub fn set_primary(&self, id: &str, primary: bool) {
        if let Some(remote) = self.remotes.lock().unwrap().get_mut(id) {
            remote.primary = primary;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn work_poll(
        &self,
        peer: &str,
        description: Option<WorkDesktop>,
    ) -> Result<String, ApiError> {
        self.work_arrival(peer, description).map(|(id, _)| id)
    }
    /// A run poll proves that the desktop can take work, even without a computer-use helper.
    /// Earlier clients send no description; their helpers still register the name and OS.
    /// Says which desktop it is, and whether it was away until this poll.
    pub fn work_arrival(
        &self,
        peer: &str,
        description: Option<WorkDesktop>,
    ) -> Result<(String, bool), ApiError> {
        use std::collections::hash_map::Entry;
        let invalid = || bad("电脑信息无效");
        let (id, device) = agent::identity(peer).ok_or_else(invalid)?;
        if description
            .as_ref()
            .is_some_and(|d| !valid_name(&d.name) || !desktop_os(&d.os))
        {
            return Err(invalid());
        }
        let mut remotes = self.remotes.lock().unwrap();
        let remote = match remotes.entry(id.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) if description.is_some() => {
                entry.insert(Remote::new(Some(device.clone())))
            }
            Entry::Vacant(_) => return Ok((id, false)),
        };
        if remote.device.as_deref() != Some(device.as_slice()) {
            return Err(invalid());
        }
        if let Some(description) = description.filter(|_| remote.helper_seen.is_none()) {
            remote.name = description.name;
            remote.os = description.os;
        }
        // Its helper may have been heard already; only a work poll takes what it missed.
        let arrived = remote
            .work_seen
            .is_none_or(|seen| seen.elapsed() >= Duration::from_secs(ONLINE_SECONDS));
        remote.work_seen = Some(Instant::now());
        Ok((id, arrived))
    }
    /// A desktop that has not been heard from for longer than counts as online.
    #[cfg(any(test, feature = "test-support"))]
    pub fn forget_seen(&self, id: &str) {
        if let Some(remote) = self.remotes.lock().unwrap().get_mut(id) {
            let past = Instant::now() - Duration::from_secs(ONLINE_SECONDS + 1);
            remote.helper_seen = remote.helper_seen.map(|_| past);
            remote.work_seen = remote.work_seen.map(|_| past);
        }
    }
    #[cfg(target_os = "macos")]
    pub fn with_desktop_socket(mut self, socket: PathBuf) -> Self {
        self.desktop_helper = super::macos_peer::Identity::new(&self.helper());
        self.desktop_socket = Some(socket);
        self
    }
    pub(super) fn control(&self, a: &App, id: &str) -> Result<Arc<Control>, String> {
        let mut controls = self.controls.lock().unwrap();
        if let Some(control) = controls.get(id) {
            return Ok(control.clone());
        }
        use rusqlite::OptionalExtension;
        let held: Option<String> =
            a.db.lock()
                .unwrap()
                .query_row(
                    "SELECT value FROM app_settings WHERE key=?1",
                    [format!("computer_control:{id}")],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| "Could not read computer control")?;
        let control = Arc::new(Control {
            held: watch::channel(held.as_deref() == Some("human")).0,
            turn: Default::default(),
            looked: Default::default(),
        });
        controls.insert(id.into(), control.clone());
        Ok(control)
    }
    pub(super) fn remote_phase(&self, id: &str, held: bool) -> &'static str {
        if !held {
            return "bot";
        }
        let remotes = self.remotes.lock().unwrap();
        if remotes
            .get(id)
            .is_some_and(|r| r.online() && r.held && r.active.is_none())
            && !self.commands.lock().unwrap().contains_key(id)
        {
            "human"
        } else {
            "taking"
        }
    }
    /// A command or file call there starts (`true`) or is over.
    pub(super) fn command(&self, id: &str, started: bool) {
        let mut commands = self.commands.lock().unwrap();
        let count = commands.entry(id.to_owned()).or_default();
        *count = if started {
            *count + 1
        } else {
            count.saturating_sub(1)
        };
        if *count == 0 {
            commands.remove(id);
        }
    }
    /// A desktop no bot may be sent to, whatever it is asked.
    pub(super) fn owner_only(&self, a: &crate::App, id: &str) -> bool {
        if id == LOCAL && super::terminal::offered(a) {
            return true;
        }
        self.remotes
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(Remote::owner_only)
    }
    /// What another of the owner's Macs still needs before a bot can work there, as its helper
    /// last said: only someone at that Mac can give it.
    pub(super) fn missing_permission(&self, id: &str) -> Option<String> {
        let remotes = self.remotes.lock().unwrap();
        let remote = remotes
            .get(id)
            .filter(|remote| remote.os == "macos" && remote.online())?;
        let given = remote.permissions?;
        let missing = if !given.accessibility {
            "辅助功能"
        } else if !given.screen_recording {
            "录屏与系统录音"
        } else {
            return None;
        };
        Some(format!(
            "电脑「{}」上的电脑操作助手还没有「{missing}」权限。告诉用户：在那台 Mac 的系统设置里打开，或在 Bot 设置的「操作电脑」里点那台电脑旁的「打开系统权限」。",
            remote.name
        ))
    }
    pub(super) fn helper(&self) -> PathBuf {
        self.dir.join("Genmubot Computer Use.app")
    }
    pub(super) async fn list(&self, a: &App) -> Vec<Value> {
        let mut computers = vec![self.local_status(a).await];
        let remotes = self.remotes.lock().unwrap();
        let mut others: Vec<_> = remotes.iter().collect();
        others.sort_by_key(|(id, _)| id.as_str());
        computers.extend(others.into_iter().map(|(id, remote)| {
            json!({
                "id": id,
                "name": remote.name,
                "os": remote.os,
                "pid": remote.pid,
                "installed": remote.helper_seen.is_some(),
                "online": remote.online(),
                "work_online": remote.work_online(),
                "screen": remote.screen,
                "terminal": remote.terminal,
                "permissions": remote.permissions,
                "owner_only": remote.owner_only(),
            })
        }));
        drop(remotes);
        for computer in computers
            .iter_mut()
            .skip(1)
            .filter(|c| c["installed"] == true)
        {
            let id = computer["id"].as_str().unwrap();
            let held = self
                .control(a, id)
                .map(|c| *c.held.borrow())
                .unwrap_or(true);
            computer["control"] = json!(self.remote_phase(id, held));
        }
        computers
    }
    pub(super) async fn local_status(&self, a: &App) -> Value {
        let control = self.control(a, LOCAL).ok();
        let held = control.as_ref().is_none_or(|c| *c.held.borrow());
        if !held {
            return self.read_local_status(a, false).await;
        }
        let _turn = match &control {
            Some(control) => Some(control.turn.lock().await),
            None => None,
        };
        self.local_status_locked(a).await
    }
    /// The caller holds this computer's turn while reconciling its helper state.
    pub(super) async fn local_status_locked(&self, a: &App) -> Value {
        self.read_local_status(a, true).await
    }
    pub(super) fn remember_local_permissions(&self, status: &Value) {
        if status.get("accessibility").is_some() || status.get("screen_recording").is_some() {
            *self.last_local_permissions.lock().unwrap() = Some(json!({
                "accessibility": status["accessibility"] == true,
                "screen_recording": status["screen_recording"] == true,
            }));
            *self.last_permission_probe.lock().unwrap() = Some(Instant::now());
        }
    }
    pub(super) fn cached_local_permissions(&self) -> Option<Value> {
        self.last_local_permissions.lock().unwrap().clone()
    }
    pub(super) fn local_permissions_granted(&self) -> bool {
        self.last_local_permissions
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|p| p["accessibility"] == true && p["screen_recording"] == true)
    }
    /// Background `announce()` calls stay passive once permissions are granted, and rate-limit
    /// probing when permissions are unknown or previously denied so a missing/broken helper is
    /// not relaunched on every poll tick.
    pub(super) fn claim_passive_permission_probe(&self) -> bool {
        if self.local_permissions_granted() {
            return false;
        }
        const REPROBE_INTERVAL: Duration = Duration::from_secs(60);
        let mut last = self.last_permission_probe.lock().unwrap();
        let due = last.is_none_or(|at| at.elapsed() >= REPROBE_INTERVAL);
        if due {
            *last = Some(Instant::now());
        }
        due
    }
    async fn read_local_status(&self, a: &App, synchronize: bool) -> Value {
        let installed = cfg!(target_os = "macos") && self.helper().exists();
        let control = self.control(a, LOCAL).ok();
        let held = control.as_ref().is_none_or(|c| *c.held.borrow());
        let tool = if synchronize && held {
            "control"
        } else {
            "status"
        };
        let mut idle_available = false;
        // Stay passive when the helper has exited after idle only once permissions are already
        // known to be granted. When permissions are unknown (before first run) or previously
        // denied, probe the helper so missing permissions are surfaced and newly granted
        // System Settings permissions take effect immediately on `/computers` refresh.
        let status = if !installed {
            None
        } else if !synchronize && !held && self.local_permissions_granted() {
            match tokio::time::timeout(
                Duration::from_secs(3),
                self.local_if_running(tool, json!({"held": held})),
            )
            .await
            {
                Ok(Some(Ok(reply))) => Some(reply),
                Ok(None) => {
                    idle_available = true;
                    None
                }
                Ok(Some(Err(_))) | Err(_) => None,
            }
        } else {
            *self.last_permission_probe.lock().unwrap() = Some(Instant::now());
            tokio::time::timeout(
                Duration::from_secs(3),
                self.local(tool, json!({"held": held})),
            )
            .await
            .ok()
            .and_then(Result::ok)
        };
        let held = control.as_ref().is_none_or(|c| *c.held.borrow());
        let live_permissions = status
            .as_ref()
            .and_then(text_of)
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        if let Some(parsed) = &live_permissions {
            self.remember_local_permissions(parsed);
        }
        let permissions = live_permissions.clone().or_else(|| {
            idle_available
                .then(|| self.cached_local_permissions())
                .flatten()
        });
        let online = live_permissions.is_some() || idle_available;
        let mut status = json!({
            "id":LOCAL,
            "name":agent::name().await.unwrap_or_else(|| "这台 Mac".into()),
            "os":"macos",
            "installed":installed,
            "online":online,
            // The owner can look at and use this one from their other devices.
            "screen":installed,
            "control":if !held { "bot" } else if !installed || live_permissions.as_ref().is_some_and(|p| p["active"] == false && p["held"] == true) { "human" } else { "taking" },
            "permissions":permissions
        });
        if super::terminal::offered(a) {
            // No desktop and no bot's hands: the owner's shell is all there is to reach.
            let name = agent::name().await.unwrap_or_else(|| "Linux".into());
            for (field, value) in [
                ("name", json!(name)),
                ("os", json!("linux")),
                ("online", json!(true)),
                ("terminal", json!(true)),
                ("owner_only", json!(true)),
            ] {
                status[field] = value;
            }
        }
        status
    }
    pub(super) async fn run(
        &self,
        computer: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        if computer == LOCAL {
            self.local(tool, arguments).await
        } else {
            self.remote(computer, tool, arguments).await
        }
    }
    #[cfg(unix)]
    fn socket(&self) -> PathBuf {
        self.desktop_socket
            .clone()
            .unwrap_or_else(|| self.dir.join("computer-use.sock"))
    }
    #[cfg(unix)]
    async fn connect_once(&self) -> Option<(tokio::net::UnixStream, Option<[u8; 32]>)> {
        let stream = tokio::net::UnixStream::connect(self.socket()).await.ok()?;
        #[cfg(target_os = "macos")]
        if self.desktop_socket.is_some() {
            let peer = self.desktop_helper.as_ref()?.authenticate(&stream)?;
            return Some((stream, Some(peer)));
        }
        Some((stream, None))
    }
    #[cfg(unix)]
    async fn connect(&self) -> Result<(tokio::net::UnixStream, Option<[u8; 32]>), String> {
        let socket = self.socket();
        if let Some(connection) = self.connect_once().await {
            return Ok(connection);
        }
        if !self.helper().exists() {
            return Err("这台电脑还没有安装电脑操作助手。".into());
        }
        // Through LaunchServices, so macOS attributes its permissions to the app itself.
        let mut launch = tokio::process::Command::new("/usr/bin/open");
        launch.arg("-g").arg(self.helper());
        let desktop = self.desktop_socket.is_some();
        if desktop {
            std::os::unix::net::SocketAddr::from_pathname(&socket)
                .map_err(|_| "电脑操作助手的套接字路径过长。")?;
            launch
                .args(["--args", "--socket"])
                .arg(&socket)
                .arg("--server-pid")
                .arg(std::process::id().to_string())
                .kill_on_drop(true);
            #[cfg(target_os = "macos")]
            {
                let token = super::macos_peer::self_token().ok_or("电脑操作助手启动失败。")?;
                let token = token
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                launch.arg("--server-token").arg(token);
                if let (Some(desktop), Some(backend)) = (
                    std::env::var_os("GENMUBOT_DESKTOP_PROCESS"),
                    std::env::var_os("GENMUBOT_DESKTOP_BACKEND"),
                ) {
                    launch
                        .arg("--desktop-token")
                        .arg(desktop)
                        .arg("--desktop-backend")
                        .arg(backend);
                }
            }
        }
        let launch_failed = "电脑操作助手启动失败。";
        let mut open = async || {
            #[cfg(target_os = "macos")]
            if desktop
                && !self
                    .desktop_helper
                    .as_ref()
                    .is_some_and(|helper| helper.is_installed())
            {
                return Err("无法验证电脑操作助手的签名。");
            }
            launch
                .status()
                .await
                .map(|status| status.success())
                .map_err(|_| launch_failed)
        };
        let mut opened = open().await?;
        let retry_interval = Duration::from_millis(500);
        let mut retry_at = tokio::time::Instant::now() + retry_interval;
        let connect = async {
            loop {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Some(connection) = self.connect_once().await {
                    return Ok(connection);
                }
                if desktop && tokio::time::Instant::now() >= retry_at {
                    // LaunchServices can reuse the old helper without forwarding arguments.
                    // Reopen after it exits, keeping one helper so its actions can finish cleanup.
                    opened |= open().await?;
                    retry_at = tokio::time::Instant::now() + retry_interval;
                }
            }
        };
        match tokio::time::timeout(Duration::from_secs(5), connect).await {
            Ok(result) => result.map_err(str::to_owned),
            Err(_) if desktop && !opened => Err(launch_failed.into()),
            Err(_) => Err("电脑操作助手没有响应。".into()),
        }
    }
    #[cfg(unix)]
    pub(super) async fn local_if_running(
        &self,
        tool: &str,
        arguments: Value,
    ) -> Option<Result<Value, String>> {
        let connection = self.connect_once().await?;
        Some(Self::exchange_local(connection, tool, arguments, |_| true).await)
    }
    #[cfg(unix)]
    pub(super) async fn local(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        self.local_checked(tool, arguments, |_| true).await
    }
    #[cfg(unix)]
    pub(super) async fn local_checked(
        &self,
        tool: &str,
        arguments: Value,
        checked: impl FnOnce(Option<[u8; 32]>) -> bool,
    ) -> Result<Value, String> {
        let connection = self.connect().await?;
        Self::exchange_local(connection, tool, arguments, checked).await
    }
    /// The helper's video of this Mac's screen: once it has answered as itself, everything after
    /// its first line is pictures, until the reader is dropped.
    #[cfg(unix)]
    pub(super) async fn stream_local(
        &self,
        arguments: Value,
    ) -> Result<tokio::io::BufReader<tokio::net::UnixStream>, String> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (mut stream, _peer) = self.connect().await?;
        #[cfg(target_os = "macos")]
        let _peer = _peer.or_else(|| super::macos_peer::peer_token(&stream));
        let line = json!({"tool":"stream","arguments":arguments}).to_string() + "\n";
        let mut reader = BufReader::with_capacity(1 << 16, {
            stream
                .write_all(line.as_bytes())
                .await
                .map_err(|_| "电脑操作助手断开了。")?;
            stream
        });
        let mut reply = String::new();
        tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut reply))
            .await
            .map_err(|_| "电脑操作超时了。")?
            .map_err(|_| "电脑操作助手断开了。")?;
        #[cfg(target_os = "macos")]
        if _peer.is_some_and(|peer| {
            !reply.ends_with('\n') || super::macos_peer::peer_token(reader.get_ref()) != Some(peer)
        }) {
            return Err("无法确认电脑操作助手的响应。".into());
        }
        let reply: Value = serde_json::from_str(&reply)
            .map_err(|_| "The helper gave an unreadable answer".to_owned())?;
        if reply["isError"] == true {
            return Err(text_of(&reply).unwrap_or("电脑操作失败了。").to_owned());
        }
        Ok(reader)
    }
    /// A stale remote hold can only be released on the same, still-running helper.
    #[cfg(unix)]
    pub(super) async fn release_remote(
        &self,
        peer: [u8; 32],
        checked: impl FnOnce(Option<[u8; 32]>) -> bool,
    ) -> Result<Option<Value>, String> {
        let Some(connection) = self.connect_once().await else {
            return Ok(None);
        };
        #[cfg(target_os = "macos")]
        let observed = connection
            .1
            .or_else(|| super::macos_peer::peer_token(&connection.0));
        #[cfg(not(target_os = "macos"))]
        let observed = connection.1;
        if observed != Some(peer) {
            return Ok(None);
        }
        Self::exchange_local(connection, "control", json!({"held":false}), checked)
            .await
            .map(Some)
    }
    #[cfg(unix)]
    async fn exchange_local(
        (mut stream, _peer): (tokio::net::UnixStream, Option<[u8; 32]>),
        tool: &str,
        arguments: Value,
        checked: impl FnOnce(Option<[u8; 32]>) -> bool,
    ) -> Result<Value, String> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        #[cfg(target_os = "macos")]
        let observed = _peer.or_else(|| super::macos_peer::peer_token(&stream));
        #[cfg(not(target_os = "macos"))]
        let observed = _peer;
        let line = json!({"tool":tool,"arguments":arguments}).to_string() + "\n";
        let exchange = async {
            #[cfg(test)]
            super::agent::pause_send().await;
            if !checked(observed) {
                return Err(std::io::Error::other("电脑操作所属会话已变化。"));
            }
            stream.write_all(line.as_bytes()).await?;
            let mut reply = String::new();
            BufReader::new(&mut stream).read_line(&mut reply).await?;
            std::io::Result::Ok(reply)
        };
        let reply = tokio::time::timeout(Duration::from_secs(CALL_SECONDS), exchange)
            .await
            .map_err(|_| "电脑操作超时了。")?
            .map_err(|_| "电脑操作助手断开了。")?;
        #[cfg(target_os = "macos")]
        if _peer.is_some_and(|peer| {
            !reply.ends_with('\n') || super::macos_peer::peer_token(&stream) != Some(peer)
        }) {
            return Err("无法确认电脑操作助手的响应。".into());
        }
        serde_json::from_str(&reply).map_err(|_| "The helper gave an unreadable answer".into())
    }
    #[cfg(windows)]
    pub(super) async fn local_if_running(
        &self,
        tool: &str,
        arguments: Value,
    ) -> Option<Result<Value, String>> {
        Some(self.local_checked(tool, arguments, |_| true).await)
    }
    #[cfg(windows)]
    pub(super) async fn local(&self, _tool: &str, _arguments: Value) -> Result<Value, String> {
        Err("这台电脑还没有安装电脑操作助手。".into())
    }
    #[cfg(windows)]
    pub(super) async fn stream_local(
        &self,
        arguments: Value,
    ) -> Result<tokio::io::BufReader<tokio::io::DuplexStream>, String> {
        super::windows_stream::start(arguments)
            .await
            .map(|stream| tokio::io::BufReader::with_capacity(1 << 16, stream))
    }
    #[cfg(windows)]
    pub(super) async fn local_checked(
        &self,
        tool: &str,
        arguments: Value,
        mut checked: impl FnMut(Option<[u8; 32]>) -> bool,
    ) -> Result<Value, String> {
        super::windows::call(tool, arguments, || checked(Some(super::windows::SELF)))
    }
    #[cfg(windows)]
    pub(super) async fn release_remote(
        &self,
        peer: [u8; 32],
        checked: impl FnMut(Option<[u8; 32]>) -> bool,
    ) -> Result<Option<Value>, String> {
        if peer != super::windows::SELF {
            return Ok(None);
        }
        self.local_checked("control", json!({"held":false}), checked)
            .await
            .map(Some)
    }
    async fn remote(&self, computer: &str, tool: &str, arguments: Value) -> Result<Value, String> {
        let (jobs, device) = self
            .remotes
            .lock()
            .unwrap()
            .get(computer)
            .filter(|remote| remote.online())
            .map(|remote| (remote.jobs.clone(), remote.device.clone()))
            .ok_or_else(|| format!("电脑 {computer} 现在不在线。"))?;
        let id = Uuid::new_v4().to_string();
        let (done, reply) = oneshot::channel();
        self.waiting.lock().unwrap().insert(
            id.clone(),
            Pending {
                device,
                claimed: false,
                result: done,
            },
        );
        let mut job = json!({"id":id,"tool":tool});
        job["arguments"] = arguments;
        let sent = jobs.send(job);
        let reply = tokio::time::timeout(Duration::from_secs(CALL_SECONDS), reply);
        let outcome = match sent {
            Ok(()) => reply.await.map_err(|_| "电脑操作超时了。").map(|r| r.ok()),
            Err(_) => Ok(None),
        };
        self.waiting.lock().unwrap().remove(&id);
        outcome?.ok_or_else(|| "电脑操作助手断开了。".into())
    }
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn windows_local_does_not_use_the_second_desktop_adapter() {
    let hub = Hub::new(PathBuf::new());
    for tool in [
        "status",
        "control",
        "request_permissions",
        "screen",
        "input",
    ] {
        assert!(hub.run(LOCAL, tool, json!({})).await.is_err(), "{tool}");
    }
}
