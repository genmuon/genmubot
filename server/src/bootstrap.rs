//! Process bootstrap, App/DB construction, TCP listener binding, CLI subcommand dispatch,
//! and graceful server lifecycle.
use crate::*;
use axum::Router;
use std::sync::{atomic::Ordering, Arc, Mutex};
use uuid::Uuid;

/// Loopback only. Lets a test instance run beside the one in use.
pub fn port() -> u16 {
    std::env::var("GENMUBOT_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(4317)
}
pub fn desktop_runtime_db() -> rusqlite::Result<Connection> {
    let db = Connection::open_in_memory()?;
    providers::init(&db)?;
    Ok(db)
}

pub fn start_desktop_execution(a: &App) {
    // A local primary can also take work for the team selected in the desktop app.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) && a.desktop {
        a.hooks.execution().spawn_desktop(a.clone());
    }
}

/// Tests: a desktop workbench on an empty in-memory database.
pub fn solo_app() -> App {
    app(Connection::open_in_memory().unwrap())
}
pub fn app(c: Connection) -> App {
    app_with_bundle(c, active_bundle().fresh())
}
pub fn app_with_bundle(c: Connection, bundle: ServerBundle) -> App {
    let origins = vec![
        format!("http://localhost:{}", port()),
        format!("http://127.0.0.1:{}", port()),
    ];
    let read_db = db_pool::ReadDbPool::from_connection(&c);
    let ServerBundle {
        hooks,
        market_hooks: _,
        channels,
        tool_provider,
        space_ext,
    } = bundle;
    let hook_test_connectors = hooks
        .test()
        .is_some_and(|t| t.allow_connector_test_overrides());
    let primary_replacement = hooks.lifecycle().primary_replacement_default();
    App {
        db: Arc::new(Mutex::new(c)),
        read_db,
        sync: Arc::new(sync_hub::SyncHub::new()),
        warm_pool: Arc::new(runner::warm_pool::WarmPool::new()),
        currency_placed: Default::default(),
        #[cfg(test)]
        currency_trace_url: None,
        #[cfg(test)]
        catalog_override: None,
        shutting_down: Default::default(),
        storage_failed: Default::default(),
        workers_done: Default::default(),
        worker_handles: Default::default(),
        workspace_root: Arc::new(std::path::PathBuf::from("data/bot-workspaces")),
        data: Default::default(),
        space: Arc::new(space::Hub::new(
            std::path::PathBuf::from("data/Genmubot"),
            std::path::PathBuf::from(hooks::TEAM_FILES),
        )),
        primary_replacement,
        bot_creation: Default::default(),
        plan_reads: Default::default(),
        csrf: Uuid::new_v4().to_string(),
        // Bots' CLIs don't inherit it: runner strips every GENMUBOT_ variable.
        launch: std::env::var("GENMUBOT_DESKTOP_TOKEN")
            .ok()
            .filter(|t| !t.is_empty()),
        local_origins: Arc::new(origins),
        stops: Default::default(),
        live_previews: Default::default(),
        projects: Default::default(),
        drain_lock: Default::default(),
        connectors: Arc::new(connectors::Hub::new_for_app(
            credentials::Store::memory(),
            hook_test_connectors,
        )),
        channels,
        tool_provider,
        space_ext,
        node_providers: Arc::new(credentials::Store::memory()),
        limits: Default::default(),
        usage: Arc::new(usage::Usage::new(
            ":memory:".into(),
            Vec::new(),
            Default::default(),
        )),
        storage_scans: Default::default(),
        computers: Arc::new(computer::Hub::new(std::path::PathBuf::new())),
        virtual_browser: Arc::new(virtual_browser::VirtualSurfaceManager::with_data_dir(
            std::path::PathBuf::new(),
        )),
        reminders: Default::default(),
        notion_cache: Default::default(),
        schedule_errors: Default::default(),
        cli: Default::default(),
        probes: Default::default(),
        profile: Arc::new(service::Profile::from_env()),
        mail_attempts: Default::default(),
        hooks,
        cat_claim: Default::default(),
        rates_refreshing: Default::default(),
        desktop: false,
        desktop_origin: None,
        desktop_primary: None,
        cached_language: Default::default(),
    }
}
/// Assemble the listening service so the embedded market keeps its own reachability/auth guard.
pub fn service_router(
    a: App,
    data: &std::path::Path,
) -> Result<Router, Box<dyn std::error::Error>> {
    let extra = if a.desktop {
        desktop_setup::routes()
    } else {
        Router::new()
    };
    let workbench = workbench_router(a.clone(), extra);
    let workbench = a.hooks.lifecycle().apply_desktop_gate(&a, workbench);
    // Outside the guards: it only turns the browser around to the guarded callback.
    let workbench = workbench.route(connectors::MCP_CALLBACK, get(mcp_callback));
    // Market API calls loop back from the primary, outside the native workbench selection gate.
    // Viewers have no business database and must never open an embedded market.
    // Skip opening the unused local `market.sqlite3` when a remote market URL is configured.
    let open_market = a.hooks.lifecycle().should_open_embedded_market(&a);
    Ok(if open_market && market::remote().is_none() {
        workbench.nest("/market", market::embedded(&a, &data.join("market"))?)
    } else {
        workbench
    })
}

pub(crate) async fn bind_listener(
    _desktop: bool,
    port: u16,
) -> std::io::Result<tokio::net::TcpListener> {
    #[cfg(windows)]
    if _desktop {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{
            setsockopt, WSAGetLastError, SOCKET_ERROR, SOL_SOCKET, SO_EXCLUSIVEADDRUSE,
        };
        let socket = tokio::net::TcpSocket::new_v4()?;
        // WinSock's default bind can be overridden by another socket using SO_REUSEADDR.
        // The desktop can trust the ready signal only for an exclusive listener.
        let enabled = 1_i32;
        // SAFETY: the raw socket belongs to `socket`, which is alive for the call; the option
        // value points at `enabled`, a live i32 whose size is passed alongside it.
        let result = unsafe {
            setsockopt(
                socket.as_raw_socket() as _,
                SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                (&raw const enabled).cast(),
                size_of_val(&enabled) as i32,
            )
        };
        if result == SOCKET_ERROR {
            // SAFETY: WSAGetLastError only reads this thread's last WinSock error.
            return Err(std::io::Error::from_raw_os_error(unsafe {
                WSAGetLastError()
            }));
        }
        socket.bind(([127, 0, 0, 1], port).into())?;
        return socket.listen(128);
    }
    tokio::net::TcpListener::bind(("127.0.0.1", port)).await
}

pub fn block_on_current_thread<F: std::future::Future>(future: F) -> std::io::Result<F::Output> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future))
}

pub fn block_on_multi_thread<F: std::future::Future>(
    desktop: bool,
    future: F,
) -> std::io::Result<F::Output> {
    let mut builder = tokio::runtime::Builder::new_multi_thread();
    if desktop {
        let desktop_workers =
            std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4));
        builder
            .worker_threads(desktop_workers)
            .max_blocking_threads(16);
    }
    Ok(builder.enable_all().build()?.block_on(future))
}

pub fn run_cli(bundle: ServerBundle) -> Result<(), Box<dyn std::error::Error>> {
    install_bundle(bundle);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let desktop = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--version"] => {
            println!("{}", release::version());
            return Ok(());
        }
        ["--build-info"] => {
            println!("{}", release::info());
            return Ok(());
        }
        [] => false,
        ["--desktop"] => true,
        ["check"] => match setup::check_command() {
            Ok(said) => {
                println!("{said}");
                return Ok(());
            }
            Err(problem) => {
                eprintln!("{problem}");
                std::process::exit(1);
            }
        },
        ["api-bridge", ..] => return block_on_current_thread(api_bridge::run(&args[1..]))?,
        ["codex-bridge", ..] => return block_on_current_thread(codex_bridge::run(&args[1..]))?,
        ["gemini-bridge", ..] => return block_on_current_thread(gemini_bridge::run(&args[1..]))?,
        [cli_setup::OPENCODE_KEY] => {
            return block_on_current_thread(cli_setup::opencode_key_command())?;
        }
        [cli_setup::OPENCODE_LOGOUT] => {
            return block_on_current_thread(cli_setup::opencode_logout_command())?;
        }
        #[cfg(target_os = "linux")]
        ["team-usage-opencode", since] => return usage::emit_worker_opencode(since),
        #[cfg(windows)]
        ["opencode-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge(
                "opencode",
                &args[1..],
            ))?;
        }
        #[cfg(windows)]
        ["claude-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge("claude", &args[1..]))?;
        }
        #[cfg(windows)]
        ["cursor-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge("cursor", &args[1..]))?;
        }
        #[cfg(windows)]
        ["antigravity-bridge", ..] => {
            return block_on_current_thread(runner::windows::native_bridge(
                "antigravity",
                &args[1..],
            ))?;
        }
        #[cfg(windows)]
        ["--internal-windows-cli-setup", op] => {
            return block_on_current_thread(cli_setup::windows_setup(op))?;
        }
        #[cfg(windows)]
        [computer::WINDOWS_DEVICE_SHELL] => {
            return block_on_current_thread(computer::windows_device_shell())?;
        }
        ["mcp-proxy", "--lease", lease] => {
            block_on_current_thread(mcp::run_proxy(std::path::Path::new(lease)))??;
            return Ok(());
        }
        _ => {
            if let Some(result) = default_lifecycle_hooks().try_cli(&args) {
                return result;
            }
            return Err(default_lifecycle_hooks().cli_usage().into());
        }
    };
    block_on_multi_thread(desktop, run_server(desktop))?
}

async fn run_server(desktop: bool) -> Result<(), Box<dyn std::error::Error>> {
    // The desktop app sends the notes, so only the server it runs keeps them. A debug build's
    // panics are the developer's own.
    if desktop && !cfg!(debug_assertions) {
        crash::install(
            "server",
            env!("CARGO_PKG_VERSION"),
            crash::dir(&service::home()),
        );
    }
    let listener = {
        Some(match bind_listener(desktop, port()).await {
            Ok(listener) => listener,
            Err(error) => {
                if desktop && error.kind() == std::io::ErrorKind::AddrInUse {
                    println!("GENMUBOT_DESKTOP_PORT_IN_USE");
                }
                return Err(error.into());
            }
        })
    };
    // Keep the desktop port reserved if HTTP stops before the process finishes draining.
    // A native connection checked against a live child must still belong to that child.
    let (listener, _desktop_port) = match listener {
        Some(listener) if desktop => {
            let listener = listener.into_std()?;
            let held = listener.try_clone()?;
            (
                Some(tokio::net::TcpListener::from_std(listener)?),
                Some(held),
            )
        }
        listener => (listener, None),
    };
    let data = service::data_dir()?;
    let database = data.join("genmubot.sqlite3");
    #[cfg(unix)]
    let db_file_id = |path: &std::path::Path| -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    };
    let mut preopened_db: Option<Connection> = None;
    #[cfg(unix)]
    let mut preopened_id: Option<(u64, u64)> = None;
    if database.try_exists()? {
        // Open read-write when possible (without SQLITE_OPEN_CREATE) so `schema::check` stays
        // strictly read-only on refusal while avoiding a second SQLite open during startup.
        match Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE) {
            Ok(c) => {
                schema::check(&c)?;
                #[cfg(unix)]
                {
                    preopened_id = db_file_id(&database);
                }
                preopened_db = Some(c);
            }
            Err(_) => {
                let c = Connection::open_with_flags(
                    &database,
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                )?;
                schema::check(&c)?;
            }
        }
    }
    service::make_data_dir()?;
    // Keep the lock through worker shutdown, even after the listener closes.
    let _data_lock = match service::lock_data(&data) {
        Ok(lock) => lock,
        Err(error) => {
            if desktop && error.kind() == std::io::ErrorKind::WouldBlock {
                println!("GENMUBOT_DESKTOP_DATA_IN_USE");
            }
            return Err(error.into());
        }
    };
    // Probe sandbox readiness (`bwrap` subprocess) on the blocking pool concurrently with DB init.
    let problem_task = (!desktop).then(|| tokio::task::spawn_blocking(|| setup::problem(true)));
    runner::clear_local_vault_runs(&data)?;
    // A viewer answers provider requests with in-memory choices. The workbench database
    // only opens for business use once the broker confirms this installation is the primary.
    let mut a = app(desktop_runtime_db()?);
    a.desktop = desktop;
    a.desktop_origin = listener
        .as_ref()
        .filter(|_| desktop)
        .map(|listener| {
            listener
                .local_addr()
                .map(|addr| format!("http://127.0.0.1:{}", addr.port()))
        })
        .transpose()?;
    a.workspace_root = Arc::new(data.join("bot-workspaces"));
    a.data = Arc::new(data.clone());
    a.space = Arc::new(space::Hub::kept(
        space::root::chosen(&data, &a.profile.home),
        std::path::PathBuf::from(hooks::TEAM_FILES),
        data.join("space-keep"),
    ));
    // Headless hosts serve desktop clients too; nothing connects until the owner shares it.
    let hooks = a.hooks.clone();
    hooks.lifecycle().configure_remote_host(&mut a);
    let hook_test = a
        .hooks
        .test()
        .is_some_and(|t| t.allow_connector_test_overrides());
    a.connectors = Arc::new(connectors::Hub::new_for_app(
        credentials::Store::open(data.join("credentials.json"))?,
        hook_test,
    ));
    if desktop {
        // Node keys stay with the machine, separately from a primary backup or migration.
        a.node_providers = Arc::new(credentials::Store::open(data.join("node-providers.json"))?);
    }
    hooks.lifecycle().recover_primary_move(&a, &data).await;
    hooks.lifecycle().verify_desktop_primary(&mut a).await?;
    let business = hooks.lifecycle().is_business_mode(&a);
    // A hot-updated backend runs from the data directory; the helper stays in the app.
    let installed = std::env::current_exe()?;
    let computers = computer::Hub::new(std::env::var_os("GENMUBOT_BUNDLE_BIN").map_or_else(
        || {
            installed
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .into()
        },
        Into::into,
    ));
    #[cfg(target_os = "macos")]
    let computers = if desktop {
        computers.with_desktop_socket(data.join(format!("cu-{}.sock", std::process::id())))
    } else {
        computers
    };
    a.computers = Arc::new(computers);
    // A viewer-only desktop uses local CLI usage data without opening a business database.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) && desktop && !business {
        // The primary asks what this computer's CLIs used, its own runs included.
        a.usage = Arc::new(usage::Usage::local(
            data.join("usage.sqlite3"),
            a.shutting_down.clone(),
            &a.profile,
        ));
        // A Bot may run here too: its CLI needs what a primary gives its own.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            service::spawn_terminal_path(None);
            #[cfg(target_os = "macos")]
            service::link_keychains();
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        service::add_cli_path();
    }
    if business {
        let c = match preopened_db.take() {
            #[cfg(unix)]
            Some(c) if preopened_id.is_some() && preopened_id == db_file_id(&database) => c,
            #[cfg(not(unix))]
            Some(c) => c,
            _ => Connection::open(&database)?,
        };
        schema::upgrade(&c, |from| {
            let label = format!("before-v{}-from-v{from}", schema::CURRENT);
            backup::take(
                &data,
                &data.join("bot-workspaces"),
                &backup::dir(),
                &label,
                backup::Scope::Databases,
            )
            .map(drop)
            .map_err(|e| e.to_string())
        })?;
        init_db(&c)?;
        // Seeds written before the app said its language, or before seeds had one.
        if let Some((code, _)) = settings::language(&c) {
            memory::localize(&c, code)?;
        }
        // Reject unsupported workspaces before touching their running state.
        // A hard kill leaves vendor-bearing leases behind. A viewer never edits host data.
        let _ = std::fs::remove_dir_all(data.join("leases"));
        let root = space::root::settle(&c, &data, &a.profile.home, desktop);
        a.workspace_root = Arc::new(root.join(space::root::BOTS));
        a.space = Arc::new(space::Hub::kept(
            root,
            std::path::PathBuf::from(hooks::TEAM_FILES),
            data.join("space-keep"),
        ));
        a.set_db(c);
        a.virtual_browser = Arc::new(virtual_browser::VirtualSurfaceManager::with_data_dir(&data));
        a.usage = Arc::new(usage::Usage::local(
            data.join("usage.sqlite3"),
            a.shutting_down.clone(),
            &a.profile,
        ));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if desktop {
            let warm_app = a.clone();
            service::spawn_terminal_path(Some(Box::new(move |changed| {
                if changed {
                    providers::warm(&warm_app);
                    warm_app.sync.bump_boot();
                }
            })));
            #[cfg(target_os = "macos")]
            service::link_keychains();
        } else {
            service::add_cli_path();
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        service::add_cli_path();
        a.hooks.lifecycle().ensure_main_bot_on_start(&a).await?;
        a.limits.refresh(&a);
        providers::warm(&a);
        runner::warm_pool::WarmPool::start_reaper(&a.warm_pool);
        backup::spawn_daily(
            data.clone(),
            (*a.workspace_root).clone(),
            backup::dir(),
            a.shutting_down.clone(),
        );
        a.hooks.execution().spawn_backups(a.clone());
        // Another machine took this server's place while it was off or before it stopped itself:
        // its data stays, and what would answer the same channels and routines twice is not run.
        let replaced = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            a.hooks.lifecycle().is_replaced_headless(&a),
        )
        .await
        .unwrap_or(false);
        if replaced {
            eprintln!("这个 GenmuID 的主服务器已经换成别的机器：这台不再运行定时任务、渠道和邮件。要换回这台，重新运行 genmubot login。");
        } else {
            bot_workbench::resume_waiting(&a)?;
            routines::spawn_scheduler(a.clone());
            mail::spawn_watch(a.clone());
            bot_pulls::follow::spawn(a.clone());
            islands::spawn_scheduler(a.clone());
            channels::spawn_all(&a);
        }
        node::take_back(&a);
        market::spawn_watcher(a.clone());
        a.hooks.lifecycle().start_background_tasks(&a, replaced)?;
    } else {
        drop(preopened_db);
    }
    // Hosting a local workbench no longer excludes viewing another one. The agent
    // stays idle until this desktop has an authenticated remote target.
    if cfg!(any(target_os = "macos", windows, target_os = "linux")) && desktop {
        computer::spawn_agent(a.clone());
    }
    start_desktop_execution(&a);
    let listener = listener.ok_or("Genmubot has no listener")?;
    let shutdown = a.clone();
    // A NAS or Linux server: say plainly when the CLIs' sandboxes cannot work here, and offer the
    // browser setup until it is set up (deploy/nas/README.md).
    if let Some(task) = problem_task {
        let problem = task.await.ok().flatten();
        if let Some(problem) = &problem {
            eprintln!("{problem}");
        }
        // Bound alone is not set up: the primary may not have been designated yet.
        let set_up = setup::is_done(&data) && a.hooks.lifecycle().is_remote_host_bound(&a);
        if let Some(port) = setup::port().filter(|_| !set_up) {
            let (a, data) = (a.clone(), data.clone());
            tokio::spawn(async move {
                let finish = a.hooks.lifecycle().setup_finish();
                if let Err(error) = setup::serve(a, port, data, problem, finish).await {
                    eprintln!("The setup page stopped: {error}");
                }
            });
        }
    }
    let workbench = service_router(a.clone(), &data)?;
    let http = workbench.into_make_service_with_connect_info::<std::net::SocketAddr>();
    if desktop {
        use std::io::Write;
        // Stdout belongs to the desktop parent. Signal only once bind and setup both succeeded.
        let mut signal = std::io::stdout().lock();
        signal.write_all(b"GENMUBOT_DESKTOP_READY\n")?;
        signal.flush()?;
        eprintln!("Genmubot listening on http://127.0.0.1:{}", port());
    } else {
        println!("Genmubot listening on http://127.0.0.1:{}", port());
    }
    if business {
        let sweep_app = a.clone();
        tokio::spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if sweep_app.shutting_down.load(Ordering::SeqCst) {
                    return;
                }
                let c = sweep_app.db();
                if let Err(e) = bot_workbench::drop_deltas(&c, None) {
                    eprintln!("Could not sweep old stream deltas: {e}");
                }
            })
            .await;
        });
    }
    let result = axum::serve(listener, http)
        .with_graceful_shutdown(async move {
            if desktop {
                // The parent never writes here; closing the pipe (including a parent crash)
                // wakes the read. Don't race Tokio's blocking stdin read against another signal.
                use tokio::io::AsyncReadExt;
                let _ = tokio::io::stdin().read(&mut [0]).await;
            } else {
                shutdown_signal().await;
            }
            begin_shutdown(&shutdown);
            shutdown.hooks.lifecycle().clear_remote_target(&shutdown);
            shutdown.hooks.lifecycle().stop_remote_host(&shutdown).await;
        })
        .await;
    // Also cancel workers if the HTTP server exits due to an error.
    begin_shutdown(&a);
    a.hooks.lifecycle().clear_remote_target(&a);
    a.hooks.lifecycle().stop_remote_host(&a).await;
    wait_workers(&a).await;
    a.read_db.reset();
    a.warm_pool.evict_all();
    a.virtual_browser.shutdown_all().await;
    result?;
    Ok(())
}
