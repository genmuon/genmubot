//! Whether Claude Code's and Codex's sandboxes can work on this machine: said when a server without
//! a desktop starts, and by `genmubot check`.
use super::*;

/// Why the CLIs' sandboxes cannot work here, or `None`. `trial` also runs bwrap once, which is
/// meaningful only where the CLIs themselves run (not in a team entry).
#[derive(Debug, PartialEq)]
pub struct SetupProblem {
    line: &'static str,
    detail: Option<String>,
}
impl From<&'static str> for SetupProblem {
    fn from(line: &'static str) -> Self {
        Self { line, detail: None }
    }
}
impl SetupProblem {
    pub fn in_language(&self, locale: &str) -> String {
        let line = settings::translated(locale, "server", self.line);
        match &self.detail {
            Some(detail) => line.replace("{0}", detail),
            None => line.to_owned(),
        }
    }
}
impl std::fmt::Display for SetupProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.in_language("zh"))
    }
}

pub fn problem(trial: bool) -> Option<SetupProblem> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    problem_in(std::path::Path::new("/"), trial)
}

fn problem_in(root: &std::path::Path, trial: bool) -> Option<SetupProblem> {
    let read = |path: &str| {
        std::fs::read_to_string(root.join(path))
            .ok()
            .map(|s| s.trim().to_owned())
    };
    // Synology's kernel is built without user namespaces: the entry is missing altogether.
    if std::fs::symlink_metadata(root.join("proc/self/ns/user")).is_err() {
        return Some("这台机器的系统不支持用户命名空间，Claude Code 和 Codex 的沙箱起不来。请改用 Genmubot 虚拟机镜像。".into());
    }
    if read("proc/sys/user/max_user_namespaces").as_deref() == Some("0")
        || read("proc/sys/kernel/unprivileged_userns_clone").as_deref() == Some("0")
    {
        return Some("这台机器关掉了用户命名空间。请在主机上运行 sudo sysctl user.max_user_namespaces=15000 kernel.unprivileged_userns_clone=1，或改用 Genmubot 虚拟机镜像。".into());
    }
    // Ubuntu 24.04 denies them to containers too.
    if read("proc/sys/kernel/apparmor_restrict_unprivileged_userns").as_deref() == Some("1") {
        return Some("这台机器的 AppArmor 不让程序建用户命名空间。请在主机上运行 sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0，或改用 Genmubot 虚拟机镜像。".into());
    }
    if trial {
        let ran = std::process::Command::new(root.join("usr/bin/bwrap"))
            .args([
                "--unshare-user",
                "--unshare-pid",
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--",
                "/bin/true",
            ])
            .output();
        match ran {
            Ok(out) if out.status.success() => {}
            Ok(out) => {
                return Some(SetupProblem { line: "沙箱试运行失败：{0}。请确认使用 Genmubot 自带的 Docker 配置，或改用 Genmubot 虚拟机镜像。", detail: Some(String::from_utf8_lossy(&out.stderr).trim().to_owned()) })
            }
            Err(error) => return Some(SetupProblem { line: "沙箱试运行失败：无法运行 bubblewrap：{0}", detail: Some(error.to_string()) }),
        }
    }
    None
}

/// `genmubot check`.
pub fn check_command() -> Result<String, String> {
    match problem(true) {
        Some(problem) => Err(problem.to_string()),
        None => Ok("可以：这台机器能跑 Claude Code 和 Codex 的沙箱，按 Docker 版装。".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_failure_translates_the_template_before_inserting_system_output() {
        let problem = SetupProblem {
            line: "沙箱试运行失败：无法运行 bubblewrap：{0}",
            detail: Some("system detail".to_string()),
        };
        for (locale, _) in settings::LANGUAGES {
            let text = problem.in_language(locale);
            assert!(
                text.contains("system detail") && !text.contains("{0}"),
                "{locale}"
            );
            if locale != "zh" {
                assert!(!text.starts_with("沙箱试运行失败"), "{locale}");
            }
        }
    }

    #[test]
    fn each_kernel_setting_that_stops_the_sandboxes_is_named() {
        let root = tempfile::tempdir().unwrap();
        let put = |path: &str, text: &str| {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        // Synology: no user namespace entry at all.
        assert!(problem_in(root.path(), false)
            .unwrap()
            .to_string()
            .contains("不支持用户命名空间"));
        put("proc/self/ns/user", "");
        assert_eq!(problem_in(root.path(), false), None);
        put("proc/sys/user/max_user_namespaces", "0\n");
        assert!(problem_in(root.path(), false)
            .unwrap()
            .to_string()
            .contains("max_user_namespaces"));
        put("proc/sys/user/max_user_namespaces", "63736\n");
        put(
            "proc/sys/kernel/apparmor_restrict_unprivileged_userns",
            "1\n",
        );
        assert!(problem_in(root.path(), false)
            .unwrap()
            .to_string()
            .contains("AppArmor"));
        put(
            "proc/sys/kernel/apparmor_restrict_unprivileged_userns",
            "0\n",
        );
        assert_eq!(problem_in(root.path(), false), None);
        assert!(problem_in(root.path(), true)
            .unwrap()
            .to_string()
            .contains("无法运行 bubblewrap"));
        if !cfg!(target_os = "linux") {
            assert_eq!(problem(true), None);
        }
    }
}
