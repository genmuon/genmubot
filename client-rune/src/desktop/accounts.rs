//! Several accounts in one Genmubot. Each keeps its own profile folder beside the first's and
//! the next port up, and its own backend, which runs whether or not the window is on it.
use super::configuration::Configuration;
use crate::{
    model::AccountRequest,
    profiles::{self, PROFILE_DIRECTORY},
};
use genmubot_client_core::Server;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The login identity on the first line and an optional team display label on the second.
const NAME: &str = ".genmubot/app/account-name";
/// Who signed out of there. The folder stays theirs: its backend keeps what it holds for
/// their GenmuID and lets no other use this computer from it.
const LEFT: &str = ".genmubot/app/account-left";
/// The avatar its owner last chose, for the list of accounts; no file while they have none.
const AVATAR: &str = ".genmubot/app/account-avatar";
/// In the first account's folder: the number of the one the window was last on.
const LAST: &str = ".genmubot/app/last-account";
pub(crate) const TEAM_ACCOUNT_NAME: &str = "团队账号";

/// The first is `.genmubot-rune`, the second `.genmubot-rune-2`, and so on, each on the next
/// port up from the first's.
fn place(config: &Configuration, number: u16) -> Option<(PathBuf, u16)> {
    let port = config.port().checked_add(number.checked_sub(1)?)?;
    Some((folder(config.home(), number), port))
}

fn folder(home: &Path, number: u16) -> PathBuf {
    home.join(match number {
        1 => PROFILE_DIRECTORY.to_owned(),
        _ => format!("{PROFILE_DIRECTORY}-{number}"),
    })
}

fn name(profile: &Path) -> Option<String> {
    owner(profile, NAME)
}

fn login_name(name: &str) -> &str {
    name.split_once('\n').map_or(name, |(login, _)| login)
}

fn is_team_name(name: &str) -> bool {
    name == TEAM_ACCOUNT_NAME || name.contains(" · ")
}

fn display_name(name: String) -> String {
    if let Some((_, label)) = name.split_once('\n') {
        label.to_owned()
    } else if is_team_name(&name) {
        genmubot_client_core::i18n::t("子账号", &[])
    } else {
        name
    }
}

fn owner(profile: &Path, file: &str) -> Option<String> {
    let name = std::fs::read_to_string(profile.join(file)).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// A fresh account's folder has no application data yet.
pub(super) fn note(profile: &Path, file: &str, line: &str) -> std::io::Result<()> {
    let file = profile.join(file);
    std::fs::create_dir_all(file.parent().unwrap_or(profile))?;
    std::fs::write(file, line)
}

/// Whether this Genmubot runs on the first account's folder, and so may have the others.
fn numbered(config: &Configuration) -> bool {
    folder(config.home(), 1) == config.profile()
}

/// The number of the account the window was last on.
fn last_number(config: &Configuration) -> Option<u16> {
    let number = std::fs::read_to_string(config.profile().join(LAST)).ok()?;
    number.trim().parse().ok().filter(|_| numbered(config))
}

/// The folder of the account the window was last on, for the look it opens with.
pub fn last(config: &Configuration) -> PathBuf {
    last_number(config)
        .map(|number| folder(config.home(), number))
        .filter(|folder| folder.is_dir())
        .unwrap_or_else(|| config.profile().to_owned())
}

struct Account {
    number: u16,
    profile: PathBuf,
    port: u16,
    /// Added since the app started.
    fresh: bool,
    backend: Option<Arc<Server>>,
    /// The worker the window left this account with, still saving its preferences.
    leaving: Option<std::thread::JoinHandle<()>>,
    /// The hot-updated backend build it started on or its worker was handed since.
    #[cfg(updates)]
    build: Option<u32>,
}

impl Account {
    fn new(number: u16, profile: PathBuf, port: u16) -> Self {
        Self {
            number,
            profile,
            port,
            fresh: false,
            backend: None,
            leaving: None,
            #[cfg(updates)]
            build: None,
        }
    }
}

pub struct Accounts {
    /// Where the numbered folders are. A Genmubot started on a folder or port of its own
    /// choosing has none, and the one account.
    home: Option<PathBuf>,
    local_chat_home: Option<PathBuf>,
    accounts: Vec<Account>,
    current: usize,
}

impl Accounts {
    pub fn open(config: &Configuration) -> Self {
        let home = config.home();
        let numbered = numbered(config);
        let mut accounts = vec![Account::new(1, config.profile().to_owned(), config.port())];
        if numbered {
            // A number whose folder is gone leaves a gap; the ones after it are still here.
            accounts.extend(profiles::all(home).into_iter().filter_map(|(folder, _)| {
                let number = profiles::number(folder.file_name()?.to_str()?)?;
                let (_, port) = place(config, number).filter(|_| number > 1)?;
                let profile =
                    crate::controller::isolated_profile(folder.clone(), Some(home.to_owned()))
                        .ok()?;
                (profile == folder).then(|| Account::new(number, profile, port))
            }));
        }
        let last = last_number(config);
        Self {
            current: accounts
                .iter()
                .position(|account| Some(account.number) == last)
                .unwrap_or(0),
            home: numbered.then(|| home.to_owned()),
            local_chat_home: config.local_chat_home().map(PathBuf::from),
            accounts,
        }
    }

    /// Whether an earlier run of the app left any account's work going. An update that installs
    /// before the backends start would leave the app talking to an older one.
    #[cfg(updates)]
    pub fn left_working(&self) -> bool {
        self.accounts
            .iter()
            .any(|account| genmubot_client_core::server::working_on(&account.profile))
    }

    /// The folder of the account the window is on.
    pub fn profile(&self) -> &Path {
        &self.accounts[self.current].profile
    }

    pub fn port(&self) -> u16 {
        self.accounts[self.current].port
    }

    /// Where the pages the window's account opens keep their sign-ins on Windows. The first
    /// account keeps the folder WebView2 made beside the program before there were several.
    #[cfg(any(windows, test))]
    pub fn webview(&self, executable: &Path) -> PathBuf {
        let account = &self.accounts[self.current];
        if self.home.is_some() && account.number == 1 {
            let mut folder = executable.as_os_str().to_owned();
            folder.push(".WebView2");
            folder.into()
        } else {
            account.profile.join(".genmubot/webview")
        }
    }

    #[cfg(updates)]
    pub fn build(&mut self) -> &mut Option<u32> {
        &mut self.accounts[self.current].build
    }

    /// Whether the window's account is the only one with a backend running. One signed out of
    /// keeps its backend until the app quits but has nothing to run, so it does not count, except
    /// for one an earlier app left at work.
    #[cfg(any(updates, target_os = "macos", target_os = "windows", test))]
    pub fn alone(&self) -> bool {
        self.accounts
            .iter()
            .enumerate()
            .filter(|(index, account)| {
                account.backend.as_ref().is_some_and(|backend| {
                    *index == self.current
                        || name(&account.profile).is_some()
                        || backend.left_at_work()
                })
            })
            .count()
            <= 1
    }

    /// Whether a backend an earlier app left still works for any account.
    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    pub fn left_at_work(&self) -> bool {
        self.accounts
            .iter()
            .filter_map(|account| account.backend.as_ref())
            .any(|backend| backend.left_at_work())
    }

    /// The window's account and the signed-in ones have a backend, and so does one signed out of
    /// whose backend an earlier app left at work: else nothing here could stop that work.
    fn wants_backend(&self, index: usize) -> bool {
        let profile = &self.accounts[index].profile;
        index == self.current
            || name(profile).is_some()
            || genmubot_client_core::server::working_on(profile)
    }

    /// Whether the worker the window last left its account with has ended.
    pub fn settled(&mut self) -> bool {
        let leaving = &mut self.accounts[self.current].leaving;
        if leaving.as_ref().is_some_and(|worker| worker.is_finished()) {
            *leaving = None;
        }
        leaving.is_none()
    }

    /// The other signed-in accounts for the window to offer, each with its avatar; `None`
    /// where there is only ever the one. One signed out of leaves the list.
    pub fn others(&self) -> Option<Vec<(u16, String, Option<String>)>> {
        self.home.as_ref()?;
        Some(
            self.accounts
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != self.current)
                .filter_map(|(_, account)| {
                    let name = display_name(name(&account.profile)?);
                    Some((account.number, name, owner(&account.profile, AVATAR)))
                })
                .collect(),
        )
    }

    /// Signed-out profiles are offered only on the login page, never in the avatar menu.
    pub fn signed_out(&self) -> Vec<(u16, String)> {
        self.accounts
            .iter()
            .enumerate()
            .filter(|(index, account)| {
                self.home.is_some()
                    && *index != self.current
                    && name(&account.profile).is_none()
                    && profiles::real_directory(&account.profile)
            })
            .filter_map(|(_, account)| {
                Some((account.number, display_name(owner(&account.profile, LEFT)?)))
            })
            .collect()
    }

    pub fn is_signed_out(&self) -> bool {
        self.signed_out_name().is_some()
    }

    /// The saved identity for GenmuID recovery. A team member's email is a display label.
    pub fn signed_out_email(&self) -> Option<String> {
        let name = self.signed_out_name()?;
        let login = login_name(&name);
        (!is_team_name(login)).then(|| login.to_owned())
    }

    fn signed_out_name(&self) -> Option<String> {
        let profile = self.profile();
        if name(profile).is_some() {
            return None;
        }
        owner(profile, LEFT)
    }

    /// The avatar the window's account has now, or none.
    pub fn pictured(&self, avatar: Option<&str>) {
        let _ = match avatar.filter(|avatar| !avatar.is_empty()) {
            Some(avatar) => note(self.profile(), AVATAR, avatar),
            None => std::fs::remove_file(self.profile().join(AVATAR)),
        };
    }

    /// Whoever signed in to the window's account, or nobody now.
    pub fn named(&self, name: Option<&str>) {
        let (signed_in, left) = (self.profile().join(NAME), self.profile().join(LEFT));
        let _ = match name {
            Some(name) => note(self.profile(), NAME, name).and(std::fs::remove_file(left)),
            None => std::fs::rename(signed_in, left),
        };
    }

    /// Changing the team's display label leaves the sign-in identity intact.
    pub fn labeled(&self, label: &str) {
        let profile = self.profile();
        if let Some(name) = name(profile) {
            let _ = note(profile, NAME, &format!("{}\n{label}", login_name(&name)));
        }
    }

    /// The backend of the window's account, with every other signed-in account's started too.
    /// `hot` is a verified hot-updated backend and its build, for the ones not yet running.
    pub fn start(&mut self, hot: Option<(u32, PathBuf)>) -> Arc<Server> {
        for index in 0..self.accounts.len() {
            if self.accounts[index].backend.is_none() && self.wants_backend(index) {
                let account = &mut self.accounts[index];
                #[cfg(updates)]
                {
                    account.build = hot.as_ref().map(|(build, _)| *build);
                }
                account.backend = Some(crate::controller::backend(
                    &account.profile,
                    self.local_chat_home.clone(),
                    account.port,
                    hot.as_ref().map(|(_, file)| file.clone()),
                ));
            }
        }
        self.accounts[self.current].backend.clone().unwrap()
    }

    /// Moves the window to the account asked for. Adding one goes to an account nobody ever
    /// signed in to before it makes another. `leave` ends the worker on the account it leaves.
    pub fn switch(
        &mut self,
        request: AccountRequest,
        leave: impl FnOnce() -> Option<std::thread::JoinHandle<()>>,
    ) -> Result<(), String> {
        let home = self.home.clone().ok_or(FAILED)?;
        let found = match request {
            AccountRequest::Switch(number) | AccountRequest::Relogin(number) => self
                .accounts
                .iter()
                .position(|account| account.number == number)
                .filter(|index| *index != self.current),
            AccountRequest::Add => self
                .accounts
                .iter()
                .enumerate()
                .position(|(index, account)| {
                    index != self.current
                        && profiles::real_directory(&account.profile)
                        && if account.fresh {
                            // Only its backend has written there.
                            name(&account.profile).is_none()
                                && owner(&account.profile, LEFT).is_none()
                        } else {
                            account.backend.is_none()
                                && std::fs::read_dir(&account.profile)
                                    .is_ok_and(|mut entries| entries.next().is_none())
                        }
                }),
        };
        let index = match (found, request) {
            (Some(index), _) => index,
            (None, AccountRequest::Switch(_) | AccountRequest::Relogin(_)) => {
                return Err(FAILED.into());
            }
            (None, AccountRequest::Add) => {
                let mut number = self
                    .accounts
                    .last()
                    .map_or(1, |account| account.number)
                    .checked_add(1)
                    .ok_or(FAILED)?;
                loop {
                    let port = self.accounts[0]
                        .port
                        .checked_add(number - 1)
                        .ok_or(FAILED)?;
                    let expected = folder(&home, number);
                    // Claim only a new directory; every existing entry occupies its number,
                    // including files, links and accounts created since we opened the list.
                    match std::fs::create_dir(&expected) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                            number = number.checked_add(1).ok_or(FAILED)?;
                            continue;
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                    if !profiles::real_directory(&expected) {
                        return Err(FAILED.into());
                    }
                    let profile =
                        crate::controller::isolated_profile(expected.clone(), Some(home.clone()))?;
                    if profile != expected {
                        return Err(FAILED.into());
                    }
                    self.accounts.push(Account {
                        fresh: true,
                        ..Account::new(number, profile, port)
                    });
                    break self.accounts.len() - 1;
                }
            }
        };
        let account = &self.accounts[index];
        if account.profile != folder(&home, account.number)
            || !profiles::real_directory(&account.profile)
        {
            return Err(FAILED.into());
        }
        self.accounts[self.current].leaving = leave();
        self.current = index;
        let _ = note(
            &self.accounts[0].profile,
            LAST,
            &self.accounts[index].number.to_string(),
        );
        Ok(())
    }
}

/// The app is closing. The workers the window left finish saving what they were handed, then
/// every account's backend stops, or finishes the work it has under way first.
impl Drop for Accounts {
    fn drop(&mut self) {
        for account in &mut self.accounts {
            if let Some(worker) = account.leaving.take() {
                let _ = worker.join();
            }
            if let Some(backend) = account.backend.take() {
                backend.leave();
            }
        }
    }
}

const FAILED: &str = "没能切换账号。";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::configuration::{Arguments, Environment};

    fn open(home: &Path) -> Accounts {
        let environment = Environment {
            real_home: Some(home.to_owned()),
            ..Environment::default()
        };
        let config = Configuration::resolve(
            &Arguments::default(),
            environment,
            crate::controller::isolated_profile,
        )
        .unwrap();
        Accounts::open(&config)
    }

    #[test]
    fn only_a_saved_personal_account_auto_requests_a_code() {
        use crate::onboarding::{Call, Onboarding, Request};
        use serde_json::json;

        let legacy_team_label = genmubot_client_core::i18n::t("子账号", &[]);
        let mut codes = Vec::new();
        for (identity, team_label, label) in [
            ("personal@example.test", None, "personal@example.test"),
            (
                TEAM_ACCOUNT_NAME,
                Some("member@example.test"),
                "member@example.test",
            ),
            (
                "team-owner@example.test",
                Some("gen12345678"),
                "gen12345678",
            ),
            (
                "member@example.test · aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
                None,
                legacy_team_label.as_str(),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().canonicalize().unwrap();
            let mut accounts = open(&home);
            accounts.named(Some(identity));
            if let Some(team_label) = team_label {
                accounts.labeled(team_label);
            }
            accounts.switch(AccountRequest::Add, || None).unwrap();
            assert_eq!(accounts.others(), Some(vec![(1, label.into(), None)]));
            accounts.switch(AccountRequest::Switch(1), || None).unwrap();
            accounts.named(None);
            accounts.switch(AccountRequest::Switch(2), || None).unwrap();
            let mut accounts = open(&home);
            assert_eq!(accounts.signed_out(), vec![(1, label.into())]);
            accounts
                .switch(AccountRequest::Relogin(1), || None)
                .unwrap();
            assert!(accounts.is_signed_out());

            let mut onboarding = Onboarding::relogin(accounts.signed_out_email());
            onboarding.session(
                Some(3),
                Ok(json!({"configured": true, "account": null})),
                true,
            );
            let code = match onboarding.take_request() {
                Some(Request::Call {
                    session: 3,
                    call: Call::Start { email, .. },
                }) => Some(email),
                None => None,
                _ => panic!("unexpected sign-in request for {label}"),
            };
            codes.push(code);
        }
        assert_eq!(
            codes,
            [
                Some("personal@example.test".into()),
                None,
                Some("team-owner@example.test".into()),
                None,
            ]
        );
    }

    #[test]
    fn account_switcher_hides_old_internal_team_labels_and_refreshes_them() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("owner · aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(
            accounts.others(),
            Some(vec![(
                1,
                genmubot_client_core::i18n::t("子账号", &[]),
                None
            )])
        );
        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        accounts.named(Some("gen12345678"));
        accounts.switch(AccountRequest::Switch(2), || None).unwrap();
        assert_eq!(
            accounts.others(),
            Some(vec![(1, "gen12345678".into(), None)])
        );
    }

    #[test]
    fn adding_goes_to_a_signed_out_account_before_making_another_and_the_last_one_reopens() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        assert_eq!(accounts.others(), Some(vec![]));
        accounts.named(Some("first@example.com"));

        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), home.join(".genmubot-rune-2"));
        assert_eq!(accounts.port(), 4439);
        let program = Path::new("/app/Genmubot.exe");
        assert_eq!(
            accounts.webview(program),
            home.join(".genmubot-rune-2/.genmubot/webview")
        );
        assert_eq!(
            accounts.others(),
            Some(vec![(1, "first@example.com".into(), None)])
        );
        // Nobody signed in to the second: adding again from the first comes back to it.
        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        assert_eq!(accounts.others(), Some(vec![]));
        assert_eq!(
            accounts.webview(program),
            Path::new("/app/Genmubot.exe.WebView2")
        );
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), home.join(".genmubot-rune-2"));
        accounts.named(Some("second@example.com"));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), home.join(".genmubot-rune-3"));
        assert_eq!(accounts.port(), 4440);
        assert!(accounts.switch(AccountRequest::Switch(9), || None).is_err());

        accounts.named(Some("third@example.com"));

        // The next launch opens on the account the window was last on.
        let again = open(&home);
        assert_eq!(again.profile(), home.join(".genmubot-rune-3"));
        assert_eq!(
            again.others(),
            Some(vec![
                (1, "first@example.com".into(), None),
                (2, "second@example.com".into(), None)
            ])
        );
        assert_eq!(profiles::all(&home).len(), 3);

        // Signed out of, the third leaves the list; its folder is still its owner's, so
        // adding an account makes a fourth.
        again.named(None);
        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        assert_eq!(
            accounts.others(),
            Some(vec![(2, "second@example.com".into(), None)])
        );
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), home.join(".genmubot-rune-4"));
        // Its owner signs in again where they left, with the avatar they choose there.
        accounts.switch(AccountRequest::Switch(3), || None).unwrap();
        accounts.named(Some("third@example.com"));
        accounts.pictured(Some("🐱"));
        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        assert_eq!(
            accounts.others().unwrap()[1],
            (3, "third@example.com".into(), Some("🐱".into()))
        );
    }

    #[test]
    fn adding_goes_back_to_an_account_nobody_signed_in_to_since_it_was_added() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("a@example.test"));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        let added = accounts.profile().to_owned();
        // Its backend starts at once and writes to its folder.
        accounts.accounts[1].backend = Some(Arc::new(Server::failed(String::new())));
        note(&added, ".genmubot/app/backend.log", "started").unwrap();

        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), added);
        assert!(!folder(&home, 3).exists());

        // Once somebody signed in it is theirs, signed out or not.
        for name in [Some("b@example.test"), None] {
            accounts.named(name);
            accounts.switch(AccountRequest::Switch(1), || None).unwrap();
            accounts.switch(AccountRequest::Add, || None).unwrap();
            assert_ne!(accounts.profile(), added);
            accounts
                .switch(AccountRequest::Relogin(2), || None)
                .unwrap();
        }
    }

    #[test]
    fn adding_does_not_take_a_profile_with_data_but_no_visible_account() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let bound = folder(&home, 2);
        let data = ".genmubot/app/desktop.json";
        note(&bound, data, "saved account data").unwrap();
        assert!(owner(&bound, NAME).is_none() && owner(&bound, LEFT).is_none());
        let mut accounts = open(&home);
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), folder(&home, 3));
        assert_eq!(
            std::fs::read_to_string(bound.join(data)).unwrap(),
            "saved account data"
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovering_a_signed_out_profile_preserves_its_data_and_the_other_backend() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("a@example.test"));
        let first = accounts.profile().to_owned();
        for (file, value) in [
            (".genmubot/data/bot", "A's original Bot"),
            (".genmubot/app/desktop.json", "A's draft and preferences"),
        ] {
            note(&first, file, value).unwrap();
        }
        accounts.switch(AccountRequest::Add, || None).unwrap();
        accounts.named(Some("b@example.test"));
        let (backend, _) =
            crate::controller::tests::ready_backend(accounts.port(), accounts.profile());
        let running = backend.state();
        accounts.accounts[1].backend = Some(backend.clone());

        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        accounts.named(None);
        accounts.switch(AccountRequest::Switch(2), || None).unwrap();
        assert_eq!(accounts.others(), Some(vec![]));
        assert_eq!(accounts.signed_out(), vec![(1, "a@example.test".into())]);
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), folder(&home, 3));
        assert_eq!(accounts.signed_out(), vec![(1, "a@example.test".into())]);
        accounts
            .switch(AccountRequest::Relogin(1), || None)
            .unwrap();
        assert_eq!(
            accounts.signed_out_name().as_deref(),
            Some("a@example.test")
        );
        // The server authenticates and checks this profile's stable owner before naming it.
        accounts.named(Some("a@example.test"));
        assert!(!accounts.is_signed_out());
        assert_eq!(accounts.profile(), first);
        assert_eq!(
            owner(&first, ".genmubot/data/bot").as_deref(),
            Some("A's original Bot")
        );
        assert_eq!(
            owner(&first, ".genmubot/app/desktop.json").as_deref(),
            Some("A's draft and preferences")
        );
        assert!(Arc::ptr_eq(
            accounts.accounts[1].backend.as_ref().unwrap(),
            &backend
        ));
        assert_eq!(backend.state(), running);
        assert_eq!(name(&folder(&home, 2)).as_deref(), Some("b@example.test"));
        assert_eq!(
            accounts.others(),
            Some(vec![(2, "b@example.test".into(), None)])
        );
    }

    #[test]
    fn work_left_in_a_signed_out_account_is_found_and_can_be_stopped() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("a@example.test"));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        accounts.accounts[0].backend = None;
        let first = accounts.accounts[0].profile.clone();
        std::fs::rename(first.join(NAME), first.join(LEFT)).unwrap();
        assert!(!accounts.wants_backend(0) && !accounts.left_at_work() && accounts.alone());

        let data = first.join(".genmubot/data");
        std::fs::create_dir_all(&data).unwrap();
        let lock = std::fs::File::create(data.join("server.lock")).unwrap();
        lock.lock().unwrap();
        let left = r#"{"app":"another","port":4438,"launch":"left","pid":1}"#;
        std::fs::write(data.join("desktop-left.json"), left).unwrap();
        assert!(accounts.wants_backend(0));
        // The program is not there: only the backend already running counts.
        let start = |profile: &Path, port| {
            let program = profile.join("no-such-program");
            let log = profile.join("log");
            Some(Arc::new(Server::start(
                program,
                port,
                profile.into(),
                log,
                "none".into(),
            )))
        };
        accounts.accounts[1].backend = start(&accounts.accounts[1].profile, 4439);
        assert!(!accounts.left_at_work() && accounts.alone());
        accounts.accounts[0].backend = start(&first, 4438);
        assert!(accounts.left_at_work() && !accounts.alone());
        drop(accounts);
        drop(lock);
    }

    #[test]
    fn closing_waits_for_the_worker_the_window_left_an_account_with() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        let saved = Arc::new(AtomicBool::new(false));
        let saving = saved.clone();
        let leave = || {
            Some(std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                saving.store(true, Ordering::Release);
            }))
        };
        accounts.switch(AccountRequest::Add, leave).unwrap();
        drop(accounts);
        assert!(saved.load(Ordering::Acquire));
    }

    #[test]
    fn an_account_after_a_folder_that_is_gone_is_still_there_on_its_own_port() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        for name in [".genmubot-rune", ".genmubot-rune-3"] {
            std::fs::create_dir(home.join(name)).unwrap();
        }
        let mut accounts = open(&home);
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), home.join(".genmubot-rune-3"));
        assert_eq!(accounts.port(), 4440);
    }

    #[cfg(unix)]
    #[test]
    fn adding_skips_linked_files_and_used_folders_created_since_opening() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("first@example.com"));
        let first = accounts.profile().to_owned();
        std::os::unix::fs::symlink(&first, folder(&home, 2)).unwrap();
        std::fs::write(folder(&home, 3), "keep this file").unwrap();
        note(&folder(&home, 4), NAME, "existing@example.com").unwrap();

        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), folder(&home, 5));
        assert_eq!(accounts.port(), 4442);
        assert!(profiles::real_directory(accounts.profile()));
        accounts.named(Some("new@example.com"));
        assert_eq!(name(&first).as_deref(), Some("first@example.com"));
        assert_eq!(std::fs::read_link(folder(&home, 2)).unwrap(), first);
        assert_eq!(
            std::fs::read_to_string(folder(&home, 3)).unwrap(),
            "keep this file"
        );
        assert_eq!(
            name(&folder(&home, 4)).as_deref(),
            Some("existing@example.com")
        );
        assert!(!folder(&home, 4).join(LAST).exists());
    }

    #[cfg(unix)]
    #[test]
    fn adding_skips_a_dangling_link_without_creating_its_target() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        let target = home.join("missing");
        std::os::unix::fs::symlink(&target, folder(&home, 2)).unwrap();

        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), folder(&home, 3));
        assert_eq!(accounts.port(), 4440);
        assert_eq!(std::fs::read_link(folder(&home, 2)).unwrap(), target);
        assert!(!target.exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_slot_replaced_by_a_link_cannot_be_switched_to_or_reused() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("first@example.com"));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        std::fs::remove_dir(folder(&home, 2)).unwrap();
        std::os::unix::fs::symlink(accounts.profile(), folder(&home, 2)).unwrap();

        assert!(
            accounts
                .switch(AccountRequest::Switch(2), || panic!("must not leave"))
                .is_err()
        );
        assert_eq!(accounts.profile(), folder(&home, 1));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        assert_eq!(accounts.profile(), folder(&home, 3));
        assert_eq!(
            name(&folder(&home, 1)).as_deref(),
            Some("first@example.com")
        );
    }

    #[test]
    fn a_genmubot_on_a_folder_of_its_own_choosing_has_the_one_account() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let config = Configuration::resolve(
            &Arguments::parse_from(["--rune-home".into(), home.join("trial").into()]).unwrap(),
            Environment {
                real_home: Some(home.clone()),
                ..Environment::default()
            },
            crate::controller::isolated_profile,
        )
        .unwrap();
        let mut accounts = Accounts::open(&config);
        assert_eq!(accounts.others(), None);
        assert!(accounts.switch(AccountRequest::Add, || None).is_err());
        assert_eq!(accounts.profile(), home.join("trial"));
        assert_eq!(
            accounts.webview(Path::new("/app/Genmubot.exe")),
            home.join("trial/.genmubot/webview")
        );
    }

    #[test]
    fn an_account_signed_out_of_does_not_hold_back_an_update() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let mut accounts = open(&home);
        accounts.named(Some("first@example.com"));
        accounts.switch(AccountRequest::Add, || None).unwrap();
        accounts.named(Some("second@example.com"));
        for account in &mut accounts.accounts {
            account.backend = Some(Arc::new(Server::failed(String::new())));
        }
        assert!(!accounts.alone());
        accounts.switch(AccountRequest::Switch(1), || None).unwrap();
        accounts.named(None);
        accounts.switch(AccountRequest::Switch(2), || None).unwrap();
        assert!(accounts.alone());
    }
}
