use super::*;

#[test]
fn computer_control_and_permission_requests_have_fixed_routes_and_explicit_user_values() {
    let state = json!({"computers":[{"id":"mac","os":"macos","installed":true,"control":"bot"},{"id":"remote","os":"windows","installed":true,"control":"human"}]});
    for (computer, held) in [("mac", true), ("mac", false), ("remote", false)] {
        let request = computer_request(
            &BotAction::SetComputerControl {
                bot: "bot".into(),
                computer: computer.into(),
                held,
            },
            &state,
        )
        .unwrap();
        assert!(matches!(request.method, Method::Post));
        assert_eq!(request.path, format!("/computers/{computer}/control"));
        assert_eq!(request.body, Some(json!({"held":held})));
    }
    let request = computer_request(
        &BotAction::RequestComputerPermissions {
            bot: "bot".into(),
            computer: "mac".into(),
        },
        &state,
    )
    .unwrap();
    assert!(matches!(request.method, Method::Post));
    assert_eq!(request.path, "/computers/mac/permissions");
    assert_eq!(request.body, Some(json!({})));
    let other = json!({"computers":[{"id":"mac-2","os":"macos"}]});
    let request = computer_request(
        &BotAction::RequestComputerPermissions {
            bot: "bot".into(),
            computer: "mac-2".into(),
        },
        &other,
    )
    .unwrap();
    assert_eq!(request.path, "/computers/mac-2/permissions");
    assert!(!BotAction::ReadComputers { bot: "bot".into() }.is_mutation());
    assert!(
        BotAction::RequestComputerPermissions {
            bot: "bot".into(),
            computer: "mac".into(),
        }
        .is_mutation()
    );
}

#[test]
fn computer_routes_reject_unlisted_taking_uninstalled_and_path_injection_targets() {
    let action = |computer: &str| BotAction::SetComputerControl {
        bot: "bot".into(),
        computer: computer.into(),
        held: true,
    };
    for state in [
        json!({"computers":[]}),
        json!({"computers":[{"id":"mac","installed":false,"control":"bot"}]}),
        json!({"computers":[{"id":"mac","installed":true,"control":"taking"}]}),
    ] {
        assert!(computer_request(&action("mac"), &state).is_err());
    }
    assert!(computer_request(&action("../../settings"), &json!({"computers":[]})).is_err());
    assert!(
        computer_request(
            &BotAction::RequestComputerPermissions {
                bot: "bot".into(),
                computer: "mac".into(),
            },
            &json!({"computers":[{"id":"mac","os":"windows"}]})
        )
        .is_err()
    );
}

#[test]
fn destructive_and_full_access_intents_are_bound_to_the_exact_resource() {
    for action in [
        BotAction::DeleteBot {
            bot: "one".into(),
            intent: Intent::Unconfirmed,
        },
        BotAction::DeleteBot {
            bot: "one".into(),
            intent: Intent::DeleteBot {
                bot: "two".into(),
                files: false,
            },
        },
        BotAction::SetAccess {
            bot: "one".into(),
            access: Access::Full,
            intent: Intent::FullAccess { bot: "two".into() },
        },
        BotAction::DeleteRoutine {
            bot: "one".into(),
            routine: "routine".into(),
            intent: Intent::DeleteRoutine {
                bot: "two".into(),
                routine: "routine".into(),
            },
        },
    ] {
        assert!(!validate_action(&action).unwrap_err().mutation_attempted);
    }
    validate_action(&BotAction::DeleteBot {
        bot: "one".into(),
        intent: Intent::DeleteBot {
            bot: "one".into(),
            files: false,
        },
    })
    .unwrap();
    validate_action(&BotAction::SetAccess {
        bot: "one".into(),
        access: Access::Workspace,
        intent: Intent::Unconfirmed,
    })
    .unwrap();
}

#[test]
fn untrusted_ids_and_invalid_choices_are_rejected_before_any_api_call() {
    for id in [
        "",
        "..",
        "../settings",
        "id?write=1",
        "%2fbots",
        "中文",
        "a/b",
    ] {
        assert!(validate_action(&BotAction::MarkUnread { bot: id.into() }).is_err());
    }
    for action in [
        BotAction::StopProcess {
            bot: "bot".into(),
            pid: 0,
        },
        BotAction::StopProcess {
            bot: "bot".into(),
            pid: u32::MAX,
        },
        BotAction::CreateGroup { name: " ".into() },
        BotAction::Rename {
            bot: "bot".into(),
            name: "a".repeat(31),
        },
        BotAction::SetDailyTokens {
            bot: "bot".into(),
            tokens: Some(0),
        },
        BotAction::SetDailyTokens {
            bot: "bot".into(),
            tokens: Some(u64::MAX),
        },
        BotAction::SetConnectors {
            bot: "bot".into(),
            connectors: Some(vec!["github".into(), "github".into()]),
        },
    ] {
        assert!(validate_action(&action).is_err());
    }
}

#[test]
fn current_main_busy_market_and_special_guards_follow_react() {
    let main = json!({"id":"bot","main":true,"can_change_provider":true});
    let confirmed = BotAction::DeleteBot {
        bot: "bot".into(),
        intent: Intent::DeleteBot {
            bot: "bot".into(),
            files: false,
        },
    };
    assert!(validate_bot(&confirmed, &main).is_err());
    assert!(
        validate_bot(
            &BotAction::SetHidden {
                bot: "bot".into(),
                hidden: true
            },
            &main
        )
        .is_err()
    );
    assert!(
        validate_bot(
            &BotAction::SetHidden {
                bot: "bot".into(),
                hidden: false
            },
            &main
        )
        .is_ok()
    );
    assert!(
        validate_bot(
            &confirmed,
            &json!({"main":false,"can_change_provider":false})
        )
        .is_err()
    );
    assert!(validate_bot(&confirmed, &json!({"main":false})).is_err());
    assert!(
        validate_bot(
            &BotAction::MakeMain { bot: "bot".into() },
            &json!({"members":[]})
        )
        .is_err()
    );
    assert!(
        validate_bot(
            &BotAction::MakeMain { bot: "bot".into() },
            &json!({"market":{}})
        )
        .is_err()
    );
    let working = json!({"can_change_provider":false});
    assert!(
        validate_bot(
            &BotAction::SetRoutineQuiet {
                bot: "bot".into(),
                routine: "r".into(),
                quiet: true
            },
            &working
        )
        .is_ok()
    );
    assert!(
        validate_bot(
            &BotAction::SetDailyTokens {
                bot: "bot".into(),
                tokens: Some(1000000)
            },
            &json!({"provider":"antigravity"})
        )
        .is_ok()
    );
    assert!(
        validate_bot(
            &BotAction::SetBackups {
                bot: "bot".into(),
                backups: vec!["claude".into(), "codex".into()]
            },
            &json!({"provider":"codex"})
        )
        .is_err()
    );
    // Mixed CLI + vendor backups validate primary vendor exclusion, duplicates, and token syntax.
    assert!(
        validate_bot(
            &BotAction::SetBackups {
                bot: "bot".into(),
                backups: vec![
                    "codex".into(),
                    "vendor:ollama".into(),
                    "vendor:anthropic".into()
                ]
            },
            &json!({"provider":"codex","vendor":"openai"})
        )
        .is_ok()
    );
    assert!(
        validate_bot(
            &BotAction::SetBackups {
                bot: "bot".into(),
                backups: vec!["vendor:openai".into()]
            },
            &json!({"provider":"codex","vendor":"openai"})
        )
        .is_err()
    );
    assert!(
        validate_action(&BotAction::SetBackups {
            bot: "bot".into(),
            backups: vec!["vendor:../escape".into()]
        })
        .is_err()
    );
    assert!(
        validate_action(&BotAction::SetBackups {
            bot: "bot".into(),
            backups: vec!["unknown".into()]
        })
        .is_err()
    );
    assert!(
        validate_action(&BotAction::SetBackups {
            bot: "bot".into(),
            backups: vec!["vendor:ollama".into(), "vendor:ollama".into()]
        })
        .is_err()
    );
    let eight: Vec<String> = (0..MAX_BACKUPS).map(|i| format!("vendor:v{i}")).collect();
    assert!(
        validate_action(&BotAction::SetBackups {
            bot: "bot".into(),
            backups: eight.clone()
        })
        .is_ok()
    );
    let mut nine = eight;
    nine.push("vendor:v8".into());
    assert!(
        validate_action(&BotAction::SetBackups {
            bot: "bot".into(),
            backups: nine
        })
        .is_err()
    );
}

#[cfg(unix)]
mod transport {
    use super::*;
    use genmubot_client_core::{Server, State};
    use std::{
        fs,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        os::unix::fs::PermissionsExt,
        sync::Arc,
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    struct Step {
        verb: &'static str,
        path: &'static str,
        body: Option<Value>,
        raw_body: Option<&'static [u8]>,
        status: u16,
        response: Option<Value>,
    }
    impl Step {
        fn read(path: &'static str, value: Value) -> Self {
            Self {
                verb: "GET",
                path,
                body: None,
                raw_body: None,
                status: 200,
                response: Some(value),
            }
        }
        fn write(
            verb: &'static str,
            path: &'static str,
            body: Option<Value>,
            value: Value,
        ) -> Self {
            Self {
                verb,
                path,
                body,
                raw_body: None,
                status: 200,
                response: Some(value),
            }
        }
        fn raw(mut self, body: &'static [u8]) -> Self {
            self.raw_body = Some(body);
            self
        }
        fn error(mut self, status: u16) -> Self {
            self.status = status;
            self
        }
        fn dropped(mut self) -> Self {
            self.response = None;
            self
        }
    }
    fn bot() -> Value {
        json!({"bot":{"id":"bot","name":"Fixture","provider":"codex","main":false,"special":null,"market":null,"can_change_provider":true}})
    }
    fn detail() -> Step {
        Step::read("/bots/bot", bot())
    }
    struct Fixture {
        home: tempfile::TempDir,
        server: Arc<Server>,
        api: Api,
        http: Option<JoinHandle<usize>>,
    }
    impl Fixture {
        fn new(steps: Vec<Step>) -> Self {
            let home = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let http = thread::spawn(move || {
                let mut writes = 0;
                for step in steps {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                assert!(
                                    Instant::now() < deadline,
                                    "missing {} {}",
                                    step.verb,
                                    step.path
                                );
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(error) => panic!("fixture accept: {error}"),
                        }
                    };
                    let (head, body) = request(&mut stream);
                    assert!(
                        head.starts_with(&format!("{} /api{} HTTP/1.1\r\n", step.verb, step.path)),
                        "{head}"
                    );
                    if let Some(raw) = step.raw_body {
                        assert_eq!(body, raw);
                        assert!(
                            head.to_lowercase()
                                .contains("content-type: application/octet-stream\r\n")
                        );
                    } else {
                        let json = (!body.is_empty())
                            .then(|| serde_json::from_slice::<Value>(&body).unwrap());
                        assert_eq!(json, step.body);
                    }
                    if step.verb != "GET" {
                        writes += 1;
                        assert!(
                            head.to_lowercase()
                                .contains("x-csrf-token: fixture-csrf\r\n")
                        );
                    }
                    if let Some(value) = step.response {
                        let body = value.to_string();
                        let status = if step.status == 200 {
                            "OK"
                        } else {
                            "Fixture Error"
                        };
                        write!(stream,"HTTP/1.1 {} {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",step.status,body.len()).unwrap();
                    }
                }
                // A repeated write would be a second accepted request. Keep listening briefly
                // after the final response, then fail rather than allowing a silent replay.
                let deadline = Instant::now() + Duration::from_millis(60);
                while Instant::now() < deadline {
                    assert!(
                        matches!(listener.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock),
                        "unexpected request/replay"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                writes
            });
            let executable = home.path().join("synthetic-owned-child");
            fs::write(
                &executable,
                "#!/bin/sh\nprintf 'GENMUBOT_DESKTOP_READY\\n'\ncat >/dev/null\n",
            )
            .unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let server = Arc::new(Server::start(
                executable,
                port,
                home.path().to_owned(),
                home.path().join("fixture.log"),
                "fixture".into(),
            ));
            let deadline = Instant::now() + Duration::from_secs(3);
            let session = loop {
                if let State::Ready(session) = server.state() {
                    break session;
                }
                assert!(
                    Instant::now() < deadline,
                    "synthetic child: {:?}",
                    server.state()
                );
                thread::sleep(Duration::from_millis(5));
            };
            let mut api = Api::new(port, server.clone(), Some(session));
            api.csrf = "fixture-csrf".into();
            Self {
                home,
                server,
                api,
                http: Some(http),
            }
        }
        fn finish(mut self) -> usize {
            self.http.take().unwrap().join().unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.quit();
            let _ = &self.home;
        }
    }
    fn request(stream: &mut TcpStream) -> (String, Vec<u8>) {
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = Vec::new();
        loop {
            let mut part = [0u8; 4096];
            let n = stream.read(&mut part).unwrap();
            assert_ne!(n, 0);
            bytes.extend_from_slice(&part[..n]);
            let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8(bytes[..end + 4].to_vec()).unwrap();
            let length = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|number| number.parse::<usize>().ok())
                })
                .unwrap_or(0);
            if bytes.len() >= end + 4 + length {
                return (head, bytes[end + 4..end + 4 + length].to_vec());
            }
        }
    }

    #[test]
    fn background_mutations_use_the_existing_raw_upload_and_bodyless_delete() {
        const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\nfixture";
        let updated = json!({"id":"bot","background":"0123456789abcdef"});
        let removed = json!({"id":"bot","background":null});
        let fixture = Fixture::new(vec![
            Step::write("POST", "/bots/bot/background", None, updated.clone()).raw(IMAGE),
            Step::write("DELETE", "/bots/bot/background", None, removed.clone()),
        ]);
        let image = fixture.home.path().join("background.png");
        fs::write(&image, IMAGE).unwrap();
        for (file, expected) in [(Some(image), updated), (None, removed)] {
            let result = execute(
                &fixture.api,
                &BotAction::SetBackground {
                    bot: "bot".into(),
                    file,
                },
            )
            .unwrap();
            assert_eq!(result.resource, Resource::Bot("bot".into()));
            assert_eq!(result.value, expected);
            assert!(result.refresh_workbench);
        }
        assert_eq!(fixture.finish(), 2);
    }

    #[test]
    fn metadata_uses_fixed_methods_and_explicit_null_values() {
        let actions = [
            (
                BotAction::SetPinned {
                    bot: "bot".into(),
                    pinned: false,
                },
                json!({"pinned":false}),
            ),
            (
                BotAction::MakeMain { bot: "bot".into() },
                json!({"main":true}),
            ),
            (
                BotAction::SetHidden {
                    bot: "bot".into(),
                    hidden: false,
                },
                json!({"hidden":false}),
            ),
            (
                BotAction::Rename {
                    bot: "bot".into(),
                    name: " 名字 ".into(),
                },
                json!({"name":"名字"}),
            ),
            (
                BotAction::MoveToGroup {
                    bot: "bot".into(),
                    group: None,
                },
                json!({"group_id":null}),
            ),
            (
                BotAction::SetConnectors {
                    bot: "bot".into(),
                    connectors: None,
                },
                json!({"connectors":null}),
            ),
            (
                BotAction::SetConnectors {
                    bot: "bot".into(),
                    connectors: Some(vec![]),
                },
                json!({"connectors":[]}),
            ),
            (
                BotAction::SetWidgets {
                    bot: "bot".into(),
                    enabled: false,
                },
                json!({"widgets_enabled":false}),
            ),
            (
                BotAction::SetDailyTokens {
                    bot: "bot".into(),
                    tokens: None,
                },
                json!({"daily_tokens":null}),
            ),
            (
                BotAction::SetBackups {
                    bot: "bot".into(),
                    backups: vec![
                        "opencode".into(),
                        "claude".into(),
                        "vendor:ollama".into(),
                        "vendor:anthropic".into(),
                    ],
                },
                json!({"backups":["opencode","claude","vendor:ollama","vendor:anthropic"]}),
            ),
            (
                BotAction::SetAccess {
                    bot: "bot".into(),
                    access: Access::Full,
                    intent: Intent::FullAccess { bot: "bot".into() },
                },
                json!({"access":"full","confirm_full":true}),
            ),
        ];
        let steps = actions
            .iter()
            .flat_map(|(_, body)| {
                [
                    detail(),
                    Step::write(
                        "PATCH",
                        "/bots/bot",
                        Some(body.clone()),
                        json!({"id":"bot"}),
                    ),
                ]
            })
            .collect();
        let fixture = Fixture::new(steps);
        let expected_writes = actions.len();
        for (action, _) in actions {
            assert!(execute(&fixture.api, &action).unwrap().refresh_workbench);
        }
        assert_eq!(fixture.finish(), expected_writes);
    }

    #[test]
    fn marking_unread_uses_the_readers_receipt() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::write(
                "POST",
                "/bots/bot/read",
                Some(json!({"unread":true})),
                json!({"ok":true}),
            ),
        ]);
        assert!(
            execute(&fixture.api, &BotAction::MarkUnread { bot: "bot".into() })
                .unwrap()
                .refresh_workbench
        );
        assert_eq!(fixture.finish(), 1);
    }

    #[test]
    fn a_bot_that_became_main_or_busy_cannot_be_deleted() {
        for value in [
            json!({"bot":{"id":"bot","main":true,"can_change_provider":true}}),
            json!({"bot":{"id":"bot","main":false,"can_change_provider":false,"provider_change_blocked_reason":"fixture busy"}}),
        ] {
            let fixture = Fixture::new(vec![Step::read("/bots/bot", value)]);
            let error = execute(
                &fixture.api,
                &BotAction::DeleteBot {
                    bot: "bot".into(),
                    intent: Intent::DeleteBot {
                        bot: "bot".into(),
                        files: false,
                    },
                },
            )
            .err()
            .unwrap();
            assert!(!error.mutation_attempted);
            assert_eq!(fixture.finish(), 0);
        }
    }

    #[test]
    fn successful_delete_uses_no_body_and_group_creation_is_not_automatically_repeated_or_moved() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::write(
                "DELETE",
                "/bots/bot",
                None,
                json!({"deleted":true,"id":"bot"}),
            ),
            Step::write(
                "POST",
                "/bot-groups",
                Some(json!({"name":"Group"})),
                json!({"id":"new-group","name":"Group"}),
            ),
        ]);
        assert!(matches!(
            execute(
                &fixture.api,
                &BotAction::DeleteBot {
                    bot: "bot".into(),
                    intent: Intent::DeleteBot {
                        bot: "bot".into(),
                        files: false
                    }
                }
            )
            .unwrap()
            .effect,
            Effect::DeletedBot(_)
        ));
        assert!(
            matches!(execute(&fixture.api,&BotAction::CreateGroup{name:"Group".into()}).unwrap().effect,Effect::CreatedGroup(id) if id=="new-group")
        );
        assert_eq!(fixture.finish(), 2);
    }

    #[test]
    fn routine_mutations_allow_working_bots_but_verify_routine_ownership() {
        let mut working = bot();
        working["bot"]["can_change_provider"] = json!(false);
        let items =
            json!({"routines":[{"id":"routine","bot_id":"bot","enabled":false,"failure_count":0}]});
        let fixture = Fixture::new(vec![
            Step::read("/bots/bot", working),
            Step::read("/bots/bot/routines", items.clone()),
            Step::write(
                "POST",
                "/routines/routine/run",
                Some(json!({})),
                json!({"started":true}),
            ),
            Step::read("/bots/bot/routines", items),
        ]);
        let done = execute(
            &fixture.api,
            &BotAction::RunRoutineNow {
                bot: "bot".into(),
                routine: "routine".into(),
            },
        )
        .unwrap();
        assert!(done.readback.unwrap().is_ok());
        assert_eq!(fixture.finish(), 1);
        let fixture = Fixture::new(vec![
            detail(),
            Step::read(
                "/bots/bot/routines",
                json!({"routines":[{"id":"routine","bot_id":"other"}]}),
            ),
        ]);
        assert!(
            !execute(
                &fixture.api,
                &BotAction::SetRoutineQuiet {
                    bot: "bot".into(),
                    routine: "routine".into(),
                    quiet: true
                }
            )
            .err()
            .unwrap()
            .mutation_attempted
        );
        assert_eq!(fixture.finish(), 0);
    }

    #[test]
    fn automatically_paused_routine_requires_resume_before_manual_run() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::read(
                "/bots/bot/routines",
                json!({"routines":[{"id":"routine","bot_id":"bot","enabled":false,"failure_count":3}]}),
            ),
        ]);
        assert!(
            !execute(
                &fixture.api,
                &BotAction::RunRoutineNow {
                    bot: "bot".into(),
                    routine: "routine".into()
                }
            )
            .err()
            .unwrap()
            .mutation_attempted
        );
        assert_eq!(fixture.finish(), 0);
    }

    #[test]
    fn retry_routine_and_read_runs_route_team_bots_with_bot_query_and_personal_without() {
        let personal_items =
            json!({"routines":[{"id":"routine","bot_id":"bot","enabled":false,"failure_count":3}]});
        let fixture = Fixture::new(vec![
            detail(),
            Step::read("/bots/bot/routines", personal_items.clone()),
            Step::write(
                "POST",
                "/routines/routine/retry",
                Some(json!({})),
                json!({"started":true}),
            ),
            Step::read("/bots/bot/routines", personal_items),
        ]);
        let done = execute(
            &fixture.api,
            &BotAction::RetryRoutine {
                bot: "bot".into(),
                routine: "routine".into(),
            },
        )
        .unwrap();
        assert!(done.readback.unwrap().is_ok());
        assert_eq!(fixture.finish(), 1);

        let mut team_bot = bot();
        team_bot["bot"]["id"] = json!("tb1");
        team_bot["bot"]["team"] = json!({"role": "admin"});
        let team_items =
            json!({"routines":[{"id":"routine","bot_id":"tb1","enabled":false,"failure_count":3}]});
        let fixture = Fixture::new(vec![
            Step::read("/bots/tb1", team_bot.clone()),
            Step::read("/bots/tb1/routines", team_items.clone()),
            Step::write(
                "POST",
                "/routines/routine/retry?bot=tb1",
                Some(json!({})),
                json!({"started":true}),
            ),
            Step::read("/bots/tb1/routines", team_items.clone()),
            Step::read("/bots/tb1", team_bot),
            Step::read("/bots/tb1/routines", team_items),
            Step::read("/routines/routine/runs?bot=tb1", json!({"runs":[]})),
        ]);
        let done = execute(
            &fixture.api,
            &BotAction::RetryRoutine {
                bot: "tb1".into(),
                routine: "routine".into(),
            },
        )
        .unwrap();
        assert!(done.readback.unwrap().is_ok());
        let runs = execute(
            &fixture.api,
            &BotAction::ReadRoutineRuns {
                bot: "tb1".into(),
                routine: "routine".into(),
            },
        )
        .unwrap();
        assert_eq!(runs.resource.path(), "/routines/routine/runs");
        assert_eq!(fixture.finish(), 1);
    }

    #[test]
    fn stopping_a_process_uses_only_listed_pid_and_keeps_write_error_when_refresh_succeeds() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::read(
                "/bots/bot/processes",
                json!([{"pid":31234,"command":"synthetic fixture only"}]),
            ),
            Step::write(
                "POST",
                "/bots/bot/processes/31234/stop",
                Some(json!({})),
                json!({"error":"fixture signal refused"}),
            )
            .error(409),
            Step::read("/bots/bot/processes", json!([])),
        ]);
        let error = execute(
            &fixture.api,
            &BotAction::StopProcess {
                bot: "bot".into(),
                pid: 31234,
            },
        )
        .err()
        .unwrap();
        assert_eq!(error.message, "fixture signal refused");
        assert_eq!(error.readback.unwrap().unwrap(), json!([]));
        assert_eq!(fixture.finish(), 1);
        let fixture = Fixture::new(vec![detail(), Step::read("/bots/bot/processes", json!([]))]);
        assert!(
            !execute(
                &fixture.api,
                &BotAction::StopProcess {
                    bot: "bot".into(),
                    pid: 31234
                }
            )
            .err()
            .unwrap()
            .mutation_attempted
        );
        assert_eq!(fixture.finish(), 0);
    }

    #[test]
    fn telegram_calls_only_the_fixed_loopback_routes() {
        let unavailable = json!({"telegram":null});
        let linked = json!({"telegram":{"username":"fixture_bot","paired":false}});
        let create = json!({"link":"https://t.me/newbot/manager/fixture_bot?name=Fixture"});
        let fixture = Fixture::new(vec![
            Step::read("/bots/bot/telegram", unavailable.clone()),
            detail(),
            Step::write(
                "POST",
                "/bots/bot/telegram/create",
                Some(json!({})),
                create.clone(),
            ),
            detail(),
            Step::write(
                "POST",
                "/bots/bot/telegram",
                Some(json!({"token":"12345:synthetic_fixture"})),
                linked.clone(),
            ),
            detail(),
            Step::write("DELETE", "/bots/bot/telegram", None, unavailable.clone()),
        ]);
        for (operation, expected) in [
            (ChannelAction::Read, unavailable.clone()),
            (ChannelAction::Create, create),
            (
                ChannelAction::Connect {
                    token: "12345:synthetic_fixture".into(),
                    app_token: String::new(),
                },
                linked,
            ),
            (
                ChannelAction::Disconnect {
                    intent: Intent::DisconnectChannel {
                        bot: "bot".into(),
                        channel: Channel::Telegram,
                    },
                },
                unavailable,
            ),
        ] {
            let action = BotAction::Channel {
                bot: "bot".into(),
                channel: Channel::Telegram,
                operation,
            };
            assert_eq!(execute(&fixture.api, &action).unwrap().value, expected);
        }
        assert_eq!(fixture.finish(), 3);
    }

    #[test]
    fn feishu_calls_only_the_fixed_loopback_routes() {
        let unavailable = json!({"feishu":null});
        let linked = json!({"feishu":{"name":"飞书助手","open":null,"code":"0a1b2c3d","paired":false,"error":null}});
        let fixture = Fixture::new(vec![
            Step::read("/bots/bot/feishu", unavailable.clone()),
            detail(),
            Step::write(
                "POST",
                "/bots/bot/feishu",
                Some(json!({"token":"cli_a1b2c3d4e5","app_token":"secret_fixture_value"})),
                linked.clone(),
            ),
            detail(),
            Step::write("DELETE", "/bots/bot/feishu", None, unavailable.clone()),
        ]);
        for (operation, expected) in [
            (ChannelAction::Read, unavailable.clone()),
            (
                ChannelAction::Connect {
                    token: "cli_a1b2c3d4e5".into(),
                    app_token: "secret_fixture_value".into(),
                },
                linked,
            ),
            (
                ChannelAction::Disconnect {
                    intent: Intent::DisconnectChannel {
                        bot: "bot".into(),
                        channel: Channel::Feishu,
                    },
                },
                unavailable,
            ),
        ] {
            let action = BotAction::Channel {
                bot: "bot".into(),
                channel: Channel::Feishu,
                operation,
            };
            assert_eq!(execute(&fixture.api, &action).unwrap().value, expected);
        }
        assert_eq!(fixture.finish(), 2);
    }

    #[test]
    fn unknown_mutation_outcome_is_returned_without_replay() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::write(
                "PATCH",
                "/bots/bot",
                Some(json!({"pinned":true})),
                json!({}),
            )
            .dropped(),
        ]);
        let error = execute(
            &fixture.api,
            &BotAction::SetPinned {
                bot: "bot".into(),
                pinned: true,
            },
        )
        .err()
        .unwrap();
        assert!(error.mutation_attempted);
        assert!(error.message.contains("尚不确定") || error.message.contains("unknown"));
        assert_eq!(fixture.finish(), 1);
    }

    #[test]
    fn retired_session_and_invalid_confirmation_make_no_request() {
        let fixture = Fixture::new(vec![]);
        let error = execute(
            &fixture.api,
            &BotAction::DeleteBot {
                bot: "bot".into(),
                intent: Intent::Unconfirmed,
            },
        )
        .err()
        .unwrap();
        assert!(!error.mutation_attempted);
        fixture.server.quit();
        let error = execute(
            &fixture.api,
            &BotAction::SetPinned {
                bot: "bot".into(),
                pinned: true,
            },
        )
        .err()
        .unwrap();
        assert!(!error.mutation_attempted);
        assert_eq!(fixture.finish(), 0);
    }

    #[test]
    fn group_assignment_and_removal_keep_bots_and_send_only_the_documented_fields() {
        let fixture = Fixture::new(vec![
            Step::read(
                "/bot-groups",
                json!({"groups":[{"id":null,"name":"未分组"},{"id":"group","name":"Work"}]}),
            ),
            detail(),
            Step::write(
                "PATCH",
                "/bots/bot",
                Some(json!({"group_id":"group"})),
                json!({"id":"bot","group_id":"group"}),
            ),
            Step::write("DELETE", "/bot-groups/group", None, json!({"deleted":true})),
        ]);
        assert_eq!(
            execute(&fixture.api, &BotAction::ReadGroups).unwrap().value["groups"][0]["id"],
            Value::Null
        );
        execute(
            &fixture.api,
            &BotAction::MoveToGroup {
                bot: "bot".into(),
                group: Some("group".into()),
            },
        )
        .unwrap();
        assert!(
            execute(
                &fixture.api,
                &BotAction::DeleteGroup {
                    group: "group".into()
                }
            )
            .unwrap()
            .refresh_workbench
        );
        assert_eq!(fixture.finish(), 2);
    }

    #[test]
    fn routine_history_pause_resume_quiet_and_confirmed_delete_use_the_existing_contract() {
        let items = json!({"routines":[{"id":"routine","bot_id":"bot","enabled":true,"quiet":false,"failure_count":0}]});
        let fixture = Fixture::new(vec![
            detail(),
            Step::read("/bots/bot/routines", items.clone()),
            Step::read(
                "/routines/routine/runs",
                json!({"runs":[{"status":"silent","at":123,"reply":null}]}),
            ),
            detail(),
            Step::read("/bots/bot/routines", items.clone()),
            Step::write(
                "PATCH",
                "/routines/routine",
                Some(json!({"enabled":false})),
                json!({"enabled":false}),
            ),
            Step::read("/bots/bot/routines", items.clone()),
            detail(),
            Step::read("/bots/bot/routines", items.clone()),
            Step::write(
                "PATCH",
                "/routines/routine",
                Some(json!({"enabled":true})),
                json!({"enabled":true}),
            ),
            Step::read("/bots/bot/routines", items.clone()),
            detail(),
            Step::read("/bots/bot/routines", items.clone()),
            Step::write(
                "PATCH",
                "/routines/routine",
                Some(json!({"quiet":true})),
                json!({"quiet":true}),
            ),
            Step::read("/bots/bot/routines", items.clone()),
            detail(),
            Step::read("/bots/bot/routines", items),
            Step::write("DELETE", "/routines/routine", None, json!({"deleted":true})),
            Step::read("/bots/bot/routines", json!({"routines":[]})),
        ]);
        assert_eq!(
            execute(
                &fixture.api,
                &BotAction::ReadRoutineRuns {
                    bot: "bot".into(),
                    routine: "routine".into()
                }
            )
            .unwrap()
            .value["runs"][0]["status"],
            "silent"
        );
        for action in [
            BotAction::SetRoutineEnabled {
                bot: "bot".into(),
                routine: "routine".into(),
                enabled: false,
            },
            BotAction::SetRoutineEnabled {
                bot: "bot".into(),
                routine: "routine".into(),
                enabled: true,
            },
            BotAction::SetRoutineQuiet {
                bot: "bot".into(),
                routine: "routine".into(),
                quiet: true,
            },
            BotAction::DeleteRoutine {
                bot: "bot".into(),
                routine: "routine".into(),
                intent: Intent::DeleteRoutine {
                    bot: "bot".into(),
                    routine: "routine".into(),
                },
            },
        ] {
            assert!(
                execute(&fixture.api, &action)
                    .unwrap()
                    .readback
                    .unwrap()
                    .is_ok()
            );
        }
        assert_eq!(fixture.finish(), 4);
    }

    #[test]
    fn a_failed_routine_readback_does_not_change_the_successful_mutation_to_a_retry() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::read(
                "/bots/bot/routines",
                json!({"routines":[{"id":"routine","bot_id":"bot"}]}),
            ),
            Step::write(
                "PATCH",
                "/routines/routine",
                Some(json!({"quiet":true})),
                json!({"quiet":true}),
            ),
            Step::read(
                "/bots/bot/routines",
                json!({"error":"fixture refresh unavailable"}),
            )
            .error(503),
        ]);
        let done = execute(
            &fixture.api,
            &BotAction::SetRoutineQuiet {
                bot: "bot".into(),
                routine: "routine".into(),
                quiet: true,
            },
        )
        .unwrap();
        assert!(matches!(done.effect, Effect::RoutineChanged { .. }));
        assert_eq!(
            done.readback.unwrap().unwrap_err(),
            "fixture refresh unavailable"
        );
        assert_eq!(fixture.finish(), 1);
    }

    #[test]
    fn computer_grant_and_mailbox_controls_do_not_forward_arbitrary_bot_fields() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::write(
                "PATCH",
                "/bots/bot",
                Some(json!({"computer_use":true})),
                json!({"id":"bot","computer_use":true}),
            ),
            detail(),
            Step::write(
                "DELETE",
                "/bots/bot/computer-grants",
                Some(json!({"computer":"mac","app":"com.fixture.App"})),
                json!({"grants":[]}),
            ),
            detail(),
            Step::read(
                "/bots/bot/mailboxes",
                json!([{"island":"mailbox","address":"fixture@example.invalid","on":false}]),
            ),
            detail(),
            Step::write(
                "POST",
                "/bots/bot/mailboxes/mailbox",
                Some(json!({"on":true})),
                json!([{"island":"mailbox","on":true}]),
            ),
        ]);
        execute(
            &fixture.api,
            &BotAction::SetComputerUse {
                bot: "bot".into(),
                enabled: true,
            },
        )
        .unwrap();
        assert!(matches!(
            execute(
                &fixture.api,
                &BotAction::RevokeComputerGrant {
                    bot: "bot".into(),
                    computer: "mac".into(),
                    app: "com.fixture.App".into()
                }
            )
            .unwrap()
            .effect,
            Effect::ComputerGrantRevoked(_)
        ));
        execute(
            &fixture.api,
            &BotAction::ReadMailboxes { bot: "bot".into() },
        )
        .unwrap();
        execute(
            &fixture.api,
            &BotAction::SetMailbox {
                bot: "bot".into(),
                island: "mailbox".into(),
                on: true,
            },
        )
        .unwrap();
        assert_eq!(fixture.finish(), 3);
    }

    #[test]
    fn revoking_a_standing_tool_yes_names_only_the_app_and_the_tool() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::write(
                "DELETE",
                "/bots/bot/tool-grants",
                Some(json!({"connector":"notion","tool":"patch_page"})),
                json!({"id":"bot","tool_grants":[]}),
            ),
        ]);
        let revoke = |connector: &str, tool: &str| BotAction::RevokeToolGrant {
            bot: "bot".into(),
            connector: connector.into(),
            tool: tool.into(),
        };
        let done = execute(&fixture.api, &revoke("notion", "patch_page")).unwrap();
        assert!(matches!(done.effect, Effect::Updated));
        assert_eq!(fixture.finish(), 1);
        // Nothing that could name another path or an endless tool leaves the client.
        for (connector, tool) in [("../bots", "patch_page"), ("notion", "")] {
            assert!(
                !validate_action(&revoke(connector, tool))
                    .unwrap_err()
                    .mutation_attempted
            );
        }
    }

    #[test]
    fn malformed_delete_acknowledgement_preserves_uncertain_outcome() {
        let fixture = Fixture::new(vec![
            detail(),
            Step::write(
                "DELETE",
                "/bots/bot",
                None,
                json!({"deleted":true,"id":"other"}),
            ),
        ]);
        let error = execute(
            &fixture.api,
            &BotAction::DeleteBot {
                bot: "bot".into(),
                intent: Intent::DeleteBot {
                    bot: "bot".into(),
                    files: false,
                },
            },
        )
        .err()
        .unwrap();
        assert!(error.mutation_attempted);
        assert!(error.message.contains("先刷新"));
        assert_eq!(fixture.finish(), 1);
    }

    #[test]
    fn deleting_with_files_uses_its_own_route_and_requires_a_file_receipt() {
        for (status, receipt, succeeds) in [
            (
                200,
                json!({"deleted":true,"id":"bot","files_deleted":true}),
                true,
            ),
            (200, json!({"deleted":true,"id":"bot"}), false),
            (404, json!({"error":"unknown API route"}), false),
        ] {
            let fixture = Fixture::new(vec![
                detail(),
                Step::write("DELETE", "/bots/bot/with-files", None, receipt).error(status),
            ]);
            let result = execute(
                &fixture.api,
                &BotAction::DeleteBot {
                    bot: "bot".into(),
                    intent: Intent::DeleteBot {
                        bot: "bot".into(),
                        files: true,
                    },
                },
            );
            if succeeds {
                assert!(matches!(result.unwrap().effect, Effect::DeletedBot(id) if id == "bot"));
            } else {
                assert!(result.err().unwrap().mutation_attempted);
            }
            assert_eq!(fixture.finish(), 1);
        }
    }

    // Compile with the HTTP fixtures; execute only when loopback testing is authorized.
    // The endpoints are a synthetic Rust listener, never the computer helper or real OS.
    #[test]
    fn computer_requests_use_synthetic_http_and_do_not_claim_permission_was_granted() {
        let machines = json!({"computers":[{"id":"mac","os":"macos","installed":true,"control":"bot","permissions":{"accessibility":false,"screen_recording":false}}]});
        let mut held = machines.clone();
        held["computers"][0]["control"] = json!("human");
        let fixture = Fixture::new(vec![
            detail(),
            Step::read("/computers", machines.clone()),
            detail(),
            Step::read("/computers", machines),
            Step::write(
                "POST",
                "/computers/mac/control",
                Some(json!({"held":true})),
                held.clone(),
            ),
            Step::read("/computers", held.clone()),
            detail(),
            Step::read("/computers", held.clone()),
            Step::write(
                "POST",
                "/computers/mac/permissions",
                Some(json!({})),
                held.clone(),
            ),
            Step::read("/computers", held),
        ]);
        assert!(matches!(
            execute(
                &fixture.api,
                &BotAction::ReadComputers { bot: "bot".into() }
            )
            .unwrap()
            .effect,
            Effect::Read
        ));
        execute(
            &fixture.api,
            &BotAction::SetComputerControl {
                bot: "bot".into(),
                computer: "mac".into(),
                held: true,
            },
        )
        .unwrap();
        let result = execute(
            &fixture.api,
            &BotAction::RequestComputerPermissions {
                bot: "bot".into(),
                computer: "mac".into(),
            },
        )
        .unwrap();
        assert_eq!(
            result.readback.unwrap().unwrap()["computers"][0]["permissions"]["accessibility"],
            false
        );
        assert_eq!(fixture.finish(), 2);
    }
}

#[test]
fn telegram_operations_validate_secret_and_confirmed_bot_without_sending() {
    let telegram = |operation| BotAction::Channel {
        bot: "fixture".into(),
        channel: Channel::Telegram,
        operation,
    };
    let connect = |token: &str| {
        telegram(ChannelAction::Connect {
            token: token.into(),
            app_token: String::new(),
        })
    };
    assert!(validate_action(&connect("12345:synthetic_fixture")).is_ok());
    assert!(validate_action(&connect("invalid/token")).is_err());
    let disconnect = |bot: &str, channel| {
        telegram(ChannelAction::Disconnect {
            intent: Intent::DisconnectChannel {
                bot: bot.into(),
                channel,
            },
        })
    };
    assert!(validate_action(&disconnect("fixture", Channel::Telegram)).is_ok());
    assert!(validate_action(&disconnect("other", Channel::Telegram)).is_err());
    assert!(validate_action(&disconnect("fixture", Channel::Slack)).is_err());
    assert!(validate_bot(&connect("12345:fixture"), &json!({"provider":"room"})).is_err());
    // Only Telegram has a window that makes its bot.
    assert!(validate_action(&telegram(ChannelAction::Create)).is_ok());
    assert!(
        validate_action(&BotAction::Channel {
            bot: "fixture".into(),
            channel: Channel::Slack,
            operation: ChannelAction::Create,
        })
        .is_err()
    );
    assert_eq!(
        Resource::Channel {
            bot: "fixture".into(),
            channel: Channel::Telegram
        }
        .path(),
        "/bots/fixture/telegram"
    );
    assert_eq!(
        telegram_look(&json!({"name":"Bot","avatar_angle":-20.0})),
        "[\"Bot\",null,null,-20,null,null]"
    );
}

#[test]
fn background_file_limit_matches_the_server() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("background.png");
    let mut image = vec![0; BACKGROUND_LIMIT];
    image[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    std::fs::write(&path, &image).unwrap();
    assert_eq!(background_file(&path).unwrap().len(), BACKGROUND_LIMIT);
    image.push(0);
    std::fs::write(&path, &image).unwrap();
    let error = background_file(&path).unwrap_err();
    assert!(!error.mutation_attempted);
    assert!(error.message.contains("10 MB"));
    std::fs::write(&path, "<svg/>").unwrap();
    assert!(!background_file(&path).unwrap_err().mutation_attempted);
}

#[test]
fn channel_token_validation_separates_slack_and_discord_shapes() {
    let slack_bot = format!("xoxb-{}", "1".repeat(55));
    let slack_app = format!("xapp-1-{}", "a".repeat(55));
    let discord = format!("{}.{}.{}", "a".repeat(24), "b".repeat(6), "c".repeat(38));
    assert!(valid_channel_tokens(Channel::Slack, &slack_bot, &slack_app));
    assert!(!valid_channel_tokens(Channel::Slack, &slack_bot, ""));
    assert!(valid_channel_tokens(Channel::Discord, &discord, ""));
    assert!(!valid_channel_tokens(
        Channel::Discord,
        &discord,
        &slack_app
    ));
    assert!(!valid_channel_tokens(Channel::Discord, &slack_bot, ""));
    assert!(!valid_channel_tokens(Channel::Discord, &slack_app, ""));
    assert!(!valid_channel_tokens(
        Channel::Discord,
        &format!(
            "xoxb-{}.{}.{}",
            "a".repeat(20),
            "b".repeat(6),
            "c".repeat(38)
        ),
        ""
    ));
    assert!(!valid_channel_tokens(Channel::Discord, &"a".repeat(70), ""));
    assert!(!valid_channel_tokens(
        Channel::Discord,
        &format!("..{}", "a".repeat(68)),
        ""
    ));
}

#[test]
fn feishu_validation_checks_route_credentials_and_confirmation() {
    assert_eq!(
        Resource::Channel {
            bot: "fixture".into(),
            channel: Channel::Feishu,
        }
        .path(),
        "/bots/fixture/feishu"
    );
    assert!(valid_channel_tokens(
        Channel::Feishu,
        "cli_a1b2c3d4e5",
        "secret_abc123"
    ));
    assert!(valid_channel_tokens(
        Channel::Feishu,
        &"a".repeat(128),
        &"b".repeat(256)
    ));
    for (app_id, app_secret) in [
        ("", "secret_abc123"),
        ("cli_a1b2c3d4e5", ""),
        ("cli_a1b2 c3d4", "secret_abc123"),
        (" cli_a1b2c3d4", "secret_abc123"),
        ("cli_a1b2c3d4", "secret\nabc"),
        ("cli_a1b2c3d4\x07", "secret_abc123"),
        ("cli_a1b2c3d4", "secret abc"),
    ] {
        assert!(
            !valid_channel_tokens(Channel::Feishu, app_id, app_secret),
            "should reject ({app_id:?}, {app_secret:?})"
        );
    }
    assert!(!valid_channel_tokens(
        Channel::Feishu,
        &"a".repeat(129),
        "secret_abc123"
    ));
    assert!(!valid_channel_tokens(
        Channel::Feishu,
        "cli_a1b2c3d4e5",
        &"b".repeat(257)
    ));
    assert!(
        validate_action(&BotAction::Channel {
            bot: "fixture".into(),
            channel: Channel::Feishu,
            operation: ChannelAction::Create,
        })
        .is_err()
    );
    assert!(
        validate_action(&BotAction::Channel {
            bot: "fixture".into(),
            channel: Channel::Feishu,
            operation: ChannelAction::Connect {
                token: "cli_a1b2c3d4e5".into(),
                app_token: "secret_abc123".into(),
            },
        })
        .is_ok()
    );
    assert!(
        validate_action(&BotAction::Channel {
            bot: "fixture".into(),
            channel: Channel::Feishu,
            operation: ChannelAction::Disconnect {
                intent: Intent::DisconnectChannel {
                    bot: "fixture".into(),
                    channel: Channel::Feishu,
                },
            },
        })
        .is_ok()
    );
    assert!(
        validate_action(&BotAction::Channel {
            bot: "fixture".into(),
            channel: Channel::Feishu,
            operation: ChannelAction::Disconnect {
                intent: Intent::DisconnectChannel {
                    bot: "fixture".into(),
                    channel: Channel::Slack,
                },
            },
        })
        .is_err()
    );
}
