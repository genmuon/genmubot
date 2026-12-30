use super::input::gesture;
use super::*;

fn human() -> State {
    let mut s = State {
        fixture: true,
        ready: true,
        panel: Some(PAGE.into()),
        ..Default::default()
    };
    preload(
        &mut s,
        json!({"computers":[{"id":"mac","screen":true,"control":"human"}]}),
        None,
    );
    s
}

fn request(s: &State, ask: Ask) -> Request {
    Request {
        session: 0,
        visit: s.screen.visit,
        computer: "mac".into(),
        ask,
        cancelled: s.screen.cancelled.clone(),
        hurry: s.screen.hurry.clone(),
    }
}

fn queued(s: &mut State) {
    s.screen.sending = true;
    s.screen
        .outbox
        .push_back(json!({"kind":"text","text":"queued"}));
    s.screen.wheel = [0.0, 35.0];
    s.screen.pressed = Some(Instant::now());
    s.edits.insert(TEXT.into(), rune::TextEdit::new("unsent"));
}

fn cleared(s: &State) {
    assert!(s.screen.outbox.is_empty());
    assert_eq!(s.screen.wheel, [0.0, 0.0]);
    assert!(s.screen.pressed.is_none());
    assert!(!s.edits.contains_key(TEXT));
}

#[test]
fn unchanged_frames_refresh_control_after_another_device_hands_back() {
    let mut s = human();
    queued(&mut s);
    let frame = request(
        &s,
        Ask::Frame {
            seen: "same".into(),
            wait: Duration::ZERO,
            streamed: false,
            display: None,
        },
    );
    apply(&mut s, frame, Ok(Answer::Frame("same".into(), None)));
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Computers))
    );
    let status = request(&s, Ask::Computers);
    apply(
        &mut s,
        status,
        Ok(Answer::Computers(
            json!({"computers":[{"id":"mac","screen":true,"control":"bot"}]}),
        )),
    );
    cleared(&s);
    s.actions.clear();
    let input = request(&s, Ask::Input(json!({})));
    apply(&mut s, input, Ok(Answer::Sent));
    send(&mut s, json!({"kind":"key","key":"return"}));
    assert!(
        s.actions
            .iter()
            .all(|a| !matches!(a, Action::Screen(r) if matches!(r.ask, Ask::Input(_))))
    );
}

#[test]
fn the_video_takes_over_from_pictures_and_hands_back_if_it_never_showed_one() {
    let frame = |s: &State| {
        request(
            s,
            Ask::Frame {
                seen: "a".into(),
                wait: Duration::ZERO,
                streamed: false,
                display: None,
            },
        )
    };
    let asked = |s: &State| -> Vec<Ask> {
        s.actions
            .iter()
            .filter_map(|a| match a {
                Action::Screen(r) if r.ask != Ask::Computers => Some(r.ask.clone()),
                _ => None,
            })
            .collect()
    };
    let mut s = human();
    let showing = crate::video::Feed::fixture(Some((3840, 2160)));
    let video = request(
        &s,
        Ask::Video {
            quality: s.screen.quality,
            display: None,
            audio: false,
            stream_id: s.screen.stream_id,
        },
    );
    apply(&mut s, video, Ok(Answer::Video(Stream(showing.clone()))));
    assert_eq!(feed(&s).and_then(|f| f.ratio()), Some(16.0 / 9.0));
    // While it shows, the pictures stop: only who holds the computer is asked, at its pace.
    s.actions.clear();
    let asked_for = frame(&s);
    apply(&mut s, asked_for, Ok(Answer::Frame("a".into(), None)));
    assert_eq!(
        asked(&s),
        [Ask::Frame {
            seen: "a".into(),
            wait: STATUS,
            streamed: true,
            display: None,
        }]
    );
    // Cut after it showed (the relay's quarter of an hour): asked for again, pictures meanwhile.
    showing.end();
    s.actions.clear();
    let asked_for = frame(&s);
    apply(&mut s, asked_for, Ok(Answer::Frame("a".into(), None)));
    assert!(matches!(asked(&s)[0], Ask::Video { .. }));
    assert!(matches!(
        asked(&s)[1],
        Ask::Frame {
            streamed: false,
            ..
        }
    ));
    assert!(!s.screen.stills);
    // Ended before its first picture: an older computer, pictures from now on.
    let never = crate::video::Feed::fixture(None);
    let video = request(
        &s,
        Ask::Video {
            quality: s.screen.quality,
            display: None,
            audio: false,
            stream_id: s.screen.stream_id,
        },
    );
    apply(&mut s, video, Ok(Answer::Video(Stream(never.clone()))));
    never.end();
    s.actions.clear();
    let asked_for = frame(&s);
    apply(&mut s, asked_for, Ok(Answer::Frame("a".into(), None)));
    assert!(s.screen.stills && s.screen.video.is_none());
    assert!(matches!(
        asked(&s).as_slice(),
        [Ask::Frame {
            streamed: false,
            ..
        }]
    ));
    // Dropping the page's hold on it stops the reading.
    let left = crate::video::Feed::fixture(Some((1, 1)));
    s.screen.video = Some(Stream(left.clone()));
    reset(&mut s);
    assert!(left.stopped());
    // So does a reply the page throws away because it reopened in the meantime.
    let late = crate::video::Feed::fixture(Some((1, 1)));
    let video = request(
        &s,
        Ask::Video {
            quality: s.screen.quality,
            display: None,
            audio: false,
            stream_id: s.screen.stream_id,
        },
    );
    reset(&mut s);
    apply(&mut s, video, Ok(Answer::Video(Stream(late.clone()))));
    assert!(late.stopped() && s.screen.video.is_none());
}

#[test]
fn refused_input_clears_unsent_text_and_refreshes_control() {
    let mut s = human();
    queued(&mut s);
    let input = request(&s, Ask::Input(json!({})));
    apply(&mut s, input, Err("not holding control".into()));
    cleared(&s);
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Computers))
    );
    s.actions.clear();
    send(&mut s, json!({"kind":"key","key":"return"}));
    assert!(
        s.actions.is_empty(),
        "input must wait for refreshed control"
    );
}

#[test]
fn a_failed_frame_is_asked_for_once_more_and_then_waits_for_the_retry_button() {
    let mut s = human();
    queued(&mut s);
    let frame = request(
        &s,
        Ask::Frame {
            seen: "same".into(),
            wait: Duration::ZERO,
            streamed: false,
            display: None,
        },
    );
    // The relay closing its connection mid-picture fails one request, not the visit.
    apply(&mut s, frame.clone(), Err("connection closed".into()));
    assert!(s.screen.failed.is_none());
    assert!(matches!(
        s.actions.as_slice(),
        [Action::Screen(r)] if matches!(&r.ask, Ask::Frame { seen, .. } if seen == "same")
    ));
    s.actions.clear();
    apply(&mut s, frame, Err("screen unavailable".into()));
    cleared(&s);
    assert!(s.screen.retried);
    let failed = s.screen.failed.take();
    watch(&mut s);
    assert!(!s.screen.retried);
    (s.screen.failed, s.screen.watching) = (failed, false);
    assert!(
        s.actions
            .iter()
            .any(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Computers))
    );
    s.actions.clear();
    let status = request(&s, Ask::Computers);
    apply(
        &mut s,
        status,
        Ok(Answer::Computers(
            json!({"computers":[{"id":"mac","screen":true,"control":"bot"}]}),
        )),
    );
    assert!(
        s.actions.is_empty(),
        "a failed capture still needs the existing retry button"
    );
    assert!(s.screen.failed.is_some());

    // If the failed device disappears, its replacement has no capture to retry.
    let status = request(&s, Ask::Computers);
    apply(
        &mut s,
        status,
        Ok(Answer::Computers(
            json!({"computers":[{"id":"pc","screen":true,"control":"bot"}]}),
        )),
    );
    assert_eq!(s.screen.chosen.as_deref(), Some("pc"));
    assert!(s.screen.failed.is_none());
    assert!(matches!(
        s.actions.as_slice(),
        [Action::Screen(r)] if r.computer == "pc" && matches!(r.ask, Ask::Frame { .. })
    ));
}

#[test]
fn a_moving_screen_is_followed_closely_and_an_input_brings_the_next_picture_at_once() {
    let mut s = human();
    let waits = |s: &State| -> Vec<Duration> {
        s.actions
            .iter()
            .filter_map(|a| match a {
                Action::Screen(Request {
                    ask: Ask::Frame { wait, .. },
                    ..
                }) => Some(*wait),
                _ => None,
            })
            .collect()
    };
    let statuses = |s: &State| {
        s.actions
            .iter()
            .filter(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Computers))
            .count()
    };
    let frame = |s: &State| {
        request(
            s,
            Ask::Frame {
                seen: "a".into(),
                wait: Duration::ZERO,
                streamed: false,
                display: None,
            },
        )
    };
    let picture = || {
        let pixels = Pixels::new();
        pixels.set(1, 1, vec![0; 4]);
        Some((pixels, 1.0, 1))
    };
    let first = frame(&s);
    apply(&mut s, first, Ok(Answer::Frame("b".into(), picture())));
    let second = frame(&s);
    apply(&mut s, second, Ok(Answer::Frame("b".into(), None)));
    assert_eq!(waits(&s), [MOVING, STILL]);
    // Who holds the computer is not asked about with every picture.
    assert_eq!(statuses(&s), 1);

    // The picture waiting its turn goes as soon as an input has landed.
    let waiting = frame(&s);
    let input = request(&s, Ask::Input(json!({})));
    apply(&mut s, input, Ok(Answer::Sent));
    let started = Instant::now();
    rest(Duration::from_secs(30), &waiting.hurry);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn choosing_another_computer_hands_the_held_one_back_and_looks_at_the_new_one() {
    let mut s = human();
    let both = json!({"computers":[
        {"id":"mac","os":"macos","installed":true,"screen":true,"control":"human"},
        {"id":"pc","os":"windows","installed":true,"online":true,"screen":true,"control":"bot"},
        {"id":"old","os":"windows","installed":true,"online":true,"control":"bot"}]});
    let status = request(&s, Ask::Computers);
    apply(&mut s, status, Ok(Answer::Computers(both.clone())));
    assert_eq!(s.screen.chosen.as_deref(), Some("mac"));
    s.actions.clear();
    s.screen.listing = true;
    choose(&mut s, "pc");
    assert!(!s.screen.listing, "choosing folds the list");
    let asked: Vec<_> = s
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Screen(r) => Some((r.computer.as_str(), r.ask.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        [
            ("mac", Ask::Control(false)),
            (
                "pc",
                Ask::Frame {
                    seen: String::new(),
                    wait: Duration::ZERO,
                    streamed: false,
                    display: None,
                }
            )
        ]
    );
    assert!(!can_input(&s), "the new one is only looked at");
    // The same one again changes nothing; one whose helper cannot do this is never the page's.
    s.actions.clear();
    choose(&mut s, "pc");
    assert!(s.actions.is_empty());
    choose(&mut s, "old");
    assert!(computer(&s).is_none());
    // It stays chosen across visits, and gives way once it is gone.
    choose(&mut s, "pc");
    reset(&mut s);
    let status = request(&s, Ask::Computers);
    apply(&mut s, status, Ok(Answer::Computers(both)));
    assert_eq!(computer(&s).unwrap()["id"], "pc");
    let status = request(&s, Ask::Computers);
    let gone = json!({"computers":[{"id":"mac","screen":true,"control":"bot"}]});
    apply(&mut s, status, Ok(Answer::Computers(gone)));
    assert_eq!(computer(&s).unwrap()["id"], "mac");
}

#[test]
fn the_list_of_computers_folds_and_offers_only_those_that_can_be_looked_at() {
    let mut s = human();
    preload(
        &mut s,
        json!({"computers":[
            {"id":"mac","name":"Mac","os":"macos","installed":true,"online":true,"screen":true,"control":"bot",
                "permissions":{"accessibility":false,"screen_recording":true}},
            {"id":"pc","name":"PC","os":"windows","installed":true,"online":true,"screen":true,"control":"bot"},
            {"id":"old","name":"Old","os":"windows","installed":true,"online":true,"control":"bot"},
            {"id":"nas","name":"NAS","os":"linux","installed":false,"control":"bot"}]}),
        None,
    );
    let mut rt = rune::Runtime::new(
        s,
        |s, _| page(s, &crate::theme::kit(false)),
        (390.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("screen-device-pc").is_none(), "folded until asked");
    let (x, y) = rt.find("screen-devices").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(rt.find("screen-device-mac").is_some());
    assert!(rt.find("screen-device-nas").is_none());
    // A helper from before this cannot be pressed.
    let (x, y) = rt.find("screen-device-old").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(2.0);
    assert_eq!(rt.state.screen.chosen.as_deref(), Some("mac"));
    let (x, y) = rt.find("screen-device-pc").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(3.0);
    assert_eq!(rt.state.screen.chosen.as_deref(), Some("pc"));
    assert!(rt.find("screen-device-pc").is_none(), "folded again");
}

#[test]
fn another_mac_short_of_a_permission_offers_to_open_the_prompts_there() {
    let other = |online: bool| {
        let mut s = human();
        preload(
            &mut s,
            json!({"computers":[
                {"id":"mac","name":"Mac","os":"macos","installed":true,"online":true,"screen":true,"control":"bot",
                    "permissions":{"accessibility":true,"screen_recording":true}},
                {"id":"mac-2","name":"iMac","os":"macos","installed":true,"online":online,"screen":true,
                    "owner_only":true,"control":"bot",
                    "permissions":{"accessibility":false,"screen_recording":true}}]}),
            None,
        );
        s.screen.chosen = Some("mac-2".into());
        rune::Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false)),
            (390.0, 700.0),
            rune::Env::new(false, 1.0),
        )
    };
    let mut rt = other(true);
    rt.frame(0.0);
    let (x, y) = rt.find("screen-permissions").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(rt.state.actions.iter().any(|a| matches!(a,
        Action::Screen(r) if r.ask == Ask::Permissions("mac-2".into()) && r.computer == "mac-2")));

    // Away, it has nobody at it to flip a switch, and says only that.
    let mut rt = other(false);
    rt.frame(0.0);
    assert!(rt.find("screen-permissions").is_none());
    assert_eq!(standing(computer(&rt.state).unwrap()).0, "不在线");
}

#[test]
fn this_device_is_marked_and_never_looked_at_from_itself() {
    let tap = |rt: &mut rune::Runtime<State>, key: &str, at: f64| {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(at);
    };
    let page_of = |s: State| {
        let mut rt = rune::Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false)),
            (390.0, 700.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt
    };
    let mac = json!({"id":"mac","name":"Mac","os":"macos","installed":true,"online":true,
        "screen":true,"control":"bot","permissions":{"accessibility":false,"screen_recording":true}});
    let pc = json!({"id":"pc","name":"PC","os":"windows","installed":true,"online":true,
        "screen":true,"control":"bot"});

    // With another computer, the page opens on that one; this Mac is listed but not offered.
    let mut s = human();
    preload(
        &mut s,
        json!({"here":"mac","computers":[mac.clone(), pc.clone()]}),
        None,
    );
    assert_eq!(s.screen.chosen.as_deref(), Some("pc"));
    let mut rt = page_of(s);
    tap(&mut rt, "screen-devices", 1.0);
    tap(&mut rt, "screen-device-mac", 2.0);
    assert_eq!(rt.state.screen.chosen.as_deref(), Some("pc"));
    // What it lacks keeps the others out, so it can be given from here.
    tap(&mut rt, "screen-here-permissions", 3.0);
    assert!(rt.state.actions.iter().any(|action| matches!(action,
        Action::Screen(r) if r.ask == Ask::Permissions("mac".into()) && r.computer == "mac")));

    // Switching to another computer still knows which one this is.
    let mut s = human();
    let other = json!({"id":"pc2","name":"PC2","os":"windows","installed":true,"online":true,
        "screen":true,"control":"bot"});
    preload(
        &mut s,
        json!({"here":"mac","computers":[mac.clone(), pc.clone(), other]}),
        None,
    );
    choose(&mut s, "pc2");
    assert_eq!(s.screen.here.as_deref(), Some("mac"));
    assert!(able(&s).all(|c| c["id"] != "mac"));

    // Alone, there is nothing to look at: the way to add another computer instead.
    let mut s = human();
    preload(&mut s, json!({"here":"mac","computers":[mac]}), None);
    assert_eq!(s.screen.chosen, None);
    let rt = page_of(s);
    assert!(rt.find("screen-devices").is_some());
    assert!(rt.find("screen-control").is_none());
    assert!(rt.elements().iter().any(|e| {
        e.text
            .as_deref()
            .is_some_and(|text| text.contains("GenmuID"))
    }));
}

#[test]
fn closing_the_page_hands_a_held_computer_back_once() {
    let handed_back = |s: &State| {
        s.actions
            .iter()
            .filter(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Control(false)))
            .count()
    };
    let mut s = human();
    left(&mut s);
    assert_eq!(handed_back(&s), 0, "the page is still open");
    s.panel = None;
    left(&mut s);
    left(&mut s);
    assert_eq!(handed_back(&s), 1);

    // Only looked at: there is nothing to hand back.
    let mut s = human();
    preload(
        &mut s,
        json!({"computers":[{"id":"mac","screen":true,"control":"bot"}]}),
        None,
    );
    s.panel = None;
    left(&mut s);
    assert_eq!(handed_back(&s), 0);

    // Taken and closed before the answer: the answer is what hands back.
    let mut s = human();
    s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("bot");
    assert!(ask(&mut s, Ask::Control(true)));
    let take = request(&s, Ask::Control(true));
    s.panel = None;
    left(&mut s);
    apply(
        &mut s,
        take,
        Ok(Answer::Computers(
            json!({"computers":[{"id":"mac","screen":true,"control":"human"}]}),
        )),
    );
    assert_eq!(handed_back(&s), 1);
}

#[test]
fn leaving_clears_input_even_before_control_is_confirmed() {
    let mut s = human();
    queued(&mut s);
    s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("bot");
    let old_input = request(&s, Ask::Input(json!({"kind":"key","key":"return"})));
    s.panel = Some("settings".into());
    left(&mut s);
    cleared(&s);
    s.actions.clear();
    apply(&mut s, old_input, Ok(Answer::Sent));
    send(&mut s, json!({"kind":"key","key":"return"}));
    assert!(s.actions.is_empty(), "leaving cannot flush an old input");
}

#[test]
fn a_pending_takeover_is_handed_back_after_switching_or_reopening() {
    for reopen in [false, true] {
        let mut s = human();
        s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("bot");
        assert!(ask(&mut s, Ask::Control(true)));
        let take = request(&s, Ask::Control(true));
        s.panel = Some("settings".into());
        left(&mut s);
        if reopen {
            s.panel = Some(PAGE.into());
            open(&mut s);
        }
        s.actions.clear();
        apply(
            &mut s,
            take,
            Ok(Answer::Computers(json!({
                "computers":[{"id":"mac","screen":true,"control":"taking"}]
            }))),
        );
        assert!(
            matches!(s.actions.as_slice(), [Action::Screen(r)] if r.ask == Ask::Control(false))
        );
        assert!(!can_input(&s));
    }
}

#[test]
fn a_reopened_page_waits_for_the_previous_control_request() {
    let mut s = human();
    assert!(ask(&mut s, Ask::Control(true)));
    assert!(!ask(&mut s, Ask::Control(true)), "one takeover at a time");
    let take = request(&s, Ask::Control(true));
    s.panel = None;
    left(&mut s);
    s.panel = Some(PAGE.into());
    open(&mut s);
    let status = request(&s, Ask::Computers);
    apply(
        &mut s,
        status,
        Ok(Answer::Computers(json!({
            "computers":[{"id":"mac","screen":true,"control":"human"}]
        }))),
    );
    assert!(
        !can_input(&s),
        "a fresh status cannot outrun an old takeover"
    );
    apply(
        &mut s,
        take,
        Ok(Answer::Computers(json!({
            "computers":[{"id":"mac","screen":true,"control":"human"}]
        }))),
    );
    assert!(
        !ask(&mut s, Ask::Control(true)),
        "wait for the old handback"
    );
    let back = request(&s, Ask::Control(false));
    apply(
        &mut s,
        back,
        Ok(Answer::Computers(json!({
            "computers":[{"id":"mac","screen":true,"control":"bot"}]
        }))),
    );
    assert!(ask(&mut s, Ask::Control(true)));
}

#[test]
fn a_takeover_reply_from_an_old_session_cannot_hand_back_the_new_one() {
    let mut s = human();
    assert!(ask(&mut s, Ask::Control(true)));
    let take = request(&s, Ask::Control(true));
    reset(&mut s);
    s.backend_session = Some(7);
    s.panel = None;
    s.actions.clear();
    apply(
        &mut s,
        take,
        Ok(Answer::Computers(json!({
            "computers":[{"id":"mac","screen":true,"control":"human"}]
        }))),
    );
    assert!(s.actions.is_empty());
}

#[cfg(unix)]
#[test]
fn requests_waiting_to_send_are_cancelled_when_the_page_closes() {
    use std::{
        fs,
        io::{Read, Write},
        net::TcpListener,
        sync::mpsc,
        thread,
    };

    let home = std::env::temp_dir().join(format!(
        "genmubot-screen-fixture-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&home).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let (server, session) = crate::controller::tests::ready_backend(port, &home);
    let mut api = Api::new(port, server.clone(), Some(session));
    api.csrf = "synthetic-screen-csrf".into();
    let (stop, stopped) = mpsc::channel();
    let http = thread::spawn(move || {
        let mut requests = 0;
        loop {
            if stopped.try_recv().is_ok() {
                return requests;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut bytes = [0; 8192];
                    let _ = stream.read(&mut bytes).unwrap();
                    requests += 1;
                    let body = r#"{"mark":"same"}"#;
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("{error}"),
            }
        }
    });
    let mut s = human();
    s.backend_session = Some(session);
    let input = Request {
        session,
        ..request(&s, Ask::Input(json!({"kind":"key","key":"return"})))
    };
    let frame = Request {
        session,
        ..request(
            &s,
            Ask::Frame {
                seen: "same".into(),
                wait: STILL,
                streamed: false,
                display: None,
            },
        )
    };
    let frame_api = api.clone();
    let waiting = thread::spawn(move || fetch(&frame_api, &frame));
    thread::sleep(Duration::from_millis(50));
    s.panel = None;
    left(&mut s);
    let input_result = fetch(&api, &input);
    let frame_result = waiting.join().unwrap();
    let back = Request {
        ask: Ask::Control(false),
        ..input
    };
    let back_result = fetch(&api, &back);
    server.advance_session().unwrap();
    let old_session_back = fetch(&api, &back);
    stop.send(()).unwrap();
    let requests = http.join().unwrap();
    server.quit();
    fs::remove_dir_all(home).unwrap();
    assert!(input_result.is_err(), "closed input must not be sent");
    assert!(
        frame_result.is_err(),
        "a delayed frame must not renew the closed lease"
    );
    assert!(back_result.is_ok(), "closing still sends the handback");
    assert!(old_session_back.is_err(), "handback cannot cross sessions");
    assert_eq!(requests, 1, "only the current-session handback is sent");
}

#[test]
fn handback_removes_input_widgets_on_desktop_and_phone() {
    for width in [980.0, 390.0] {
        let mut s = human();
        crate::fixtures::screen(&mut s);
        queued(&mut s);
        let mut rt = rune::Runtime::new(
            s,
            |s, _| page(s, &crate::theme::kit(false)),
            (width, 700.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        // A phone types into a field; a computer's own keyboard goes straight through.
        assert_eq!(rt.find(TEXT).is_some(), TOUCH);
        assert_eq!(rt.find("screen-key-return").is_some(), TOUCH);
        let status = request(&rt.state, Ask::Computers);
        rt.update(|s, _| {
            apply(
                s,
                status,
                Ok(Answer::Computers(
                    json!({"computers":[{"id":"mac","screen":true,"control":"bot"}]}),
                )),
            );
        });
        rt.frame(1.0);
        assert!(rt.find(TEXT).is_none());
        for key in ["return", "delete", "escape"] {
            assert!(rt.find(&format!("screen-key-{key}")).is_none());
        }
        cleared(&rt.state);
        assert!(rt.find("screen-control").is_some());
        // Looking on again, a press on the picture takes control as the button does.
        rt.update(|s, _| s.actions.clear());
        let (x, y) = rt.find("screen-picture").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(2.0);
        assert!(
            rt.state
                .actions
                .iter()
                .any(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Control(true)))
        );
    }
}

#[test]
fn held_this_keyboard_types_on_that_computer() {
    use rune::{Ime, Key, KeyEvent, Mods};
    let key = |key, mods| pressed(&KeyEvent { key, mods });
    let cmd = Mods {
        cmd: true,
        ..Default::default()
    };
    let shift = Mods {
        shift: true,
        ..Default::default()
    };
    assert_eq!(
        key(Key::Text("A".into()), shift),
        Some(json!({"kind":"text","text":"A"}))
    );
    assert_eq!(
        key(Key::Command('c'), cmd),
        Some(json!({"kind":"key","key":"cmd+c"}))
    );
    assert_eq!(
        key(Key::Tab, shift),
        Some(json!({"kind":"key","key":"shift+tab"}))
    );
    assert_eq!(
        key(Key::Backspace, Mods::default()),
        Some(json!({"kind":"key","key":"delete"}))
    );
    // Punctuation chords map cleanly to helper key names.
    let ctrl = Mods {
        ctrl: true,
        ..Default::default()
    };
    for (ch, mods, expected) in [
        (',', cmd, "cmd+comma"),
        ('[', cmd, "cmd+leftbracket"),
        (']', cmd, "cmd+rightbracket"),
        ('/', ctrl, "ctrl+slash"),
        ('=', cmd, "cmd+equal"),
        ('-', cmd, "cmd+minus"),
        (';', cmd, "cmd+semicolon"),
        ('\'', cmd, "cmd+quote"),
        ('\\', cmd, "cmd+backslash"),
        ('.', cmd, "cmd+period"),
        ('`', cmd, "cmd+grave"),
    ] {
        assert_eq!(
            key(Key::Command(ch), mods),
            Some(json!({"kind":"key","key":expected})),
            "punctuation chord {ch:?}"
        );
    }
    if TOUCH {
        return;
    }
    let mut s = human();
    crate::fixtures::screen(&mut s);
    let mut rt = rune::Runtime::new(
        s,
        |s, _| page(s, &crate::theme::kit(false)),
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    let keyboard = elements
        .iter()
        .find(|el| el.key.as_deref() == Some("screen-keyboard"))
        .unwrap();
    let label = keyboard.label.as_deref().unwrap();
    assert!(label.contains(&tr("远程屏幕")) && label.contains(&tr("键盘")));
    rt.update(|s, _| s.screen.sending = true);
    let (x, y) = rt.find("screen-picture").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    rt.update(|s, _| s.screen.outbox.clear());
    for typed in ["h", "i"] {
        rt.key(KeyEvent {
            key: Key::Text(typed.into()),
            mods: Mods::default(),
        });
    }
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(2.0);
    rt.ime(Ime::Commit("你好".into()));
    rt.frame(3.0);
    // Typed while one input is on its way, the letters go together.
    assert_eq!(
        Vec::from(rt.state.screen.outbox.clone()),
        [
            json!({"kind":"text","text":"hi"}),
            json!({"kind":"key","key":"return"}),
            json!({"kind":"text","text":"你好"}),
        ]
    );
}

#[test]
fn desktop_input_stays_with_the_focused_remote_picture() {
    use rune::{Ime, Key, KeyEvent, Mods};
    if TOUCH {
        return;
    }
    let mut s = human();
    crate::fixtures::screen(&mut s);
    s.screen.sending = true;
    let mut rt = rune::Runtime::new(
        s,
        |s, _| page(s, &crate::theme::kit(false)),
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let press = |rt: &mut rune::Runtime<State>, key| {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.0);
    };
    let click = |rt: &mut rune::Runtime<State>, key| {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    };
    let clear = |rt: &mut rune::Runtime<State>| {
        rt.update(|s, _| {
            s.screen.outbox.clear();
            s.actions.clear();
        })
    };
    press(&mut rt, Key::Text("before focus".into()));
    rt.ime(Ime::Commit("本地".into()));
    rt.frame(0.0);
    assert!(rt.state.screen.outbox.is_empty());

    click(&mut rt, "screen-picture");
    assert!(rt.state.screen.keyboard.focused);
    assert!(rt.state.screen.outbox.iter().any(|i| i["kind"] == "click"));
    clear(&mut rt);
    press(&mut rt, Key::Text("remote".into()));
    rt.ime(Ime::Commit("远端".into()));
    rt.frame(0.0);
    assert_eq!(
        Vec::from(rt.state.screen.outbox.clone()),
        [json!({"kind":"text","text":"remote远端"})]
    );

    for local in [
        "screen-devices",
        "screen-here-permissions",
        "screen-control",
    ] {
        click(&mut rt, "screen-picture");
        assert!(rt.state.screen.keyboard.focused);
        rt.ime(Ime::Preedit("拼写中".into(), None, Vec::new()));
        rt.frame(0.0);
        assert!(rt.state.screen.keyboard.preedit().is_some());
        click(&mut rt, local);
        assert!(!rt.state.screen.keyboard.focused, "{local}");
        assert!(rt.state.screen.keyboard.preedit().is_none());
        clear(&mut rt);
        // Navigation remains local; a composition begun on the picture cannot follow it.
        press(&mut rt, Key::Down);
        rt.ime(Ime::Commit("本地".into()));
        rt.frame(0.0);
        assert!(rt.state.screen.outbox.is_empty(), "{local}");
        assert!(sent_inputs(&rt.state).is_empty(), "{local}");
        press(&mut rt, Key::Tab);
        assert!(
            rt.state.screen.outbox.is_empty(),
            "local Tab must not be forwarded"
        );
        assert!(sent_inputs(&rt.state).is_empty());
    }
}

#[test]
fn the_phone_field_and_buttons_keep_the_existing_input_protocol() {
    use rune::{Ime, Key, KeyEvent, Mods};
    let mut rt = rune::Runtime::new(
        human(),
        |s, _| typing(s, &crate::theme::kit(false)),
        (390.0, 200.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find(TEXT).unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.ime(Ime::Commit("手机文字".into()));
    rt.frame(0.0);
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(0.0);
    assert_eq!(
        sent_inputs(&rt.state),
        [json!({"kind":"text","text":"手机文字"})]
    );
    let (x, y) = rt.find("screen-key-delete").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    assert_eq!(
        Vec::from(rt.state.screen.outbox.clone()),
        [json!({"kind":"key","key":"delete"})]
    );
}

#[test]
fn a_placeholder_never_accepts_desktop_keyboard_or_ime() {
    use rune::{Ime, Key, KeyEvent, Mods};
    if TOUCH {
        return;
    }
    let mut s = human();
    s.screen.sending = true;
    let mut rt = rune::Runtime::new(
        s,
        |s, _| page(s, &crate::theme::kit(false)),
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("screen-picture").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.update(|s, _| s.screen.outbox.clear());
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.ime(Ime::Commit("没有画面".into()));
    rt.frame(0.0);
    assert!(rt.state.screen.outbox.is_empty());
}

#[test]
fn old_status_cannot_restore_input_after_a_refusal_or_handback() {
    for refusal in [true, false] {
        let mut s = human();
        let old = request(&s, Ask::Computers);
        if refusal {
            let input = request(&s, Ask::Input(json!({})));
            apply(&mut s, input, Err("refused".into()));
        } else {
            ask(&mut s, Ask::Control(false));
        }
        assert!(!apply(
            &mut s,
            old,
            Ok(Answer::Computers(
                json!({"computers":[{"id":"mac","screen":true,"control":"human"}]})
            ))
        ));
        assert!(!can_input(&s));
        let fresh = request(&s, Ask::Computers);
        apply(
            &mut s,
            fresh,
            Ok(Answer::Computers(
                json!({"computers":[{"id":"mac","screen":true,"control":"human"}]}),
            )),
        );
        assert_eq!(can_input(&s), refusal);
        if !refusal {
            let back = request(&s, Ask::Control(false));
            apply(
                &mut s,
                back,
                Ok(Answer::Computers(json!({
                    "computers":[{"id":"mac","screen":true,"control":"bot"}]
                }))),
            );
            assert!(!can_input(&s));
            let fresh = request(&s, Ask::Computers);
            apply(
                &mut s,
                fresh,
                Ok(Answer::Computers(json!({
                    "computers":[{"id":"mac","screen":true,"control":"human"}]
                }))),
            );
            assert!(can_input(&s));
        }
    }
}

#[test]
fn failed_status_can_be_retried_without_replaying_input() {
    let mut s = human();
    queued(&mut s);
    let status = request(&s, Ask::Computers);
    apply(&mut s, status, Err("offline".into()));
    cleared(&s);
    assert!(!can_input(&s));
    assert!(s.screen.failed.is_some());
    s.actions.clear();
    watch(&mut s);
    assert!(
        matches!(s.actions.as_slice(), [Action::Screen(r)] if matches!(r.ask, Ask::Frame { .. }))
    );
    assert!(!can_input(&s));
}

#[test]
fn a_takeover_still_stopping_is_asked_about_again_with_each_picture() {
    let asked = |control: &str| {
        let mut s = State {
            fixture: true,
            panel: Some(PAGE.into()),
            ..Default::default()
        };
        preload(
            &mut s,
            json!({"computers":[{"id":"mac","screen":true,"control":control}]}),
            None,
        );
        let seen = String::new();
        let request = Request {
            session: 0,
            visit: s.screen.visit,
            computer: "mac".into(),
            ask: Ask::Frame {
                seen,
                wait: Duration::ZERO,
                streamed: false,
                display: None,
            },
            cancelled: s.screen.cancelled.clone(),
            hurry: s.screen.hurry.clone(),
        };
        apply(&mut s, request, Ok(Answer::Frame("a".into(), None)));
        let again = |a: &Action| matches!(a, Action::Screen(r) if r.ask == Ask::Computers);
        s.actions.iter().any(again)
    };
    assert!(asked("taking"));
    assert!(asked("human"));
    assert!(asked("bot"));
}

#[test]
fn wheel_travel_goes_before_a_click_made_after_it() {
    let mut s = human();
    (s.screen.sending, s.screen.wheel, s.screen.wheel_at) = (true, [0.0, 35.0], [0.5, 0.25]);
    let click = json!({"kind":"click","x":0.1,"y":0.1});
    send(&mut s, click.clone());
    let scroll = json!({"kind":"scroll","x":0.5,"y":0.25,"dx":0,"dy":3});
    assert_eq!(s.screen.outbox, [scroll, click]);
}

fn sent_inputs(s: &State) -> Vec<Value> {
    s.actions
        .iter()
        .filter_map(|action| match action {
            Action::Screen(Request {
                ask: Ask::Input(input),
                ..
            }) => Some(input.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn sub_line_wheel_travel_does_not_cross_a_discrete_input() {
    let inputs = [
        json!({"kind":"click","x":0.75,"y":0.5}),
        json!({"kind":"key","key":"return"}),
        json!({"kind":"text","text":"hello"}),
        json!({"kind":"drag","x":0.25,"y":0.125,"to_x":0.75,"to_y":0.5}),
    ];
    for input in inputs {
        for travel in [[0.0, 6.0], [-6.0, 0.0], [6.0, -6.0]] {
            for in_flight in [false, true] {
                let mut s = human();
                s.screen.sending = in_flight;
                s.screen.wheel = travel;
                s.screen.wheel_at = [0.25, 0.125];
                pump(&mut s);
                assert!(sent_inputs(&s).is_empty());
                send(&mut s, input.clone());
                s.screen.wheel[0] += travel[0];
                s.screen.wheel[1] += travel[1];
                s.screen.wheel_at = [0.75, 0.5];
                pump(&mut s);
                if in_flight {
                    let previous = request(&s, Ask::Input(json!({"kind":"key","key":"escape"})));
                    apply(&mut s, previous, Ok(Answer::Sent));
                }
                assert_eq!(sent_inputs(&s).as_slice(), std::slice::from_ref(&input));
                let discrete = request(&s, Ask::Input(input.clone()));
                apply(&mut s, discrete, Ok(Answer::Sent));
                assert_eq!(sent_inputs(&s).as_slice(), std::slice::from_ref(&input));
                s.screen.wheel[0] += travel[0] / 6.0 * 4.0;
                s.screen.wheel[1] += travel[1] / 6.0 * 4.0;
                pump(&mut s);
                let scroll = json!({"kind":"scroll","x":0.75,"y":0.5,
                    "dx":(travel[0] / 6.0) as i32,"dy":(travel[1] / 6.0) as i32});
                assert_eq!(sent_inputs(&s), [input.clone(), scroll]);
            }
        }
    }
}

#[test]
fn sub_line_wheel_travel_accumulates_without_a_discrete_input() {
    for travel in [[0.0, 6.0], [-6.0, 0.0], [6.0, -6.0]] {
        let mut s = human();
        s.screen.wheel_at = [0.25, 0.125];
        s.screen.wheel = travel;
        pump(&mut s);
        assert!(sent_inputs(&s).is_empty());
        s.screen.wheel[0] += travel[0];
        s.screen.wheel[1] += travel[1];
        pump(&mut s);
        let scroll = json!({"kind":"scroll","x":0.25,"y":0.125,
            "dx":(travel[0] / 6.0) as i32,"dy":(travel[1] / 6.0) as i32});
        assert_eq!(sent_inputs(&s), [scroll]);
    }
}

#[test]
fn whole_line_wheel_travel_keeps_its_place_before_a_discrete_input() {
    let mut s = human();
    s.screen.sending = true;
    s.screen.wheel = [0.0, 35.0];
    s.screen.wheel_at = [0.25, 0.125];
    let click = json!({"kind":"click","x":0.75,"y":0.5});
    send(&mut s, click.clone());
    s.screen.wheel = [0.0, -20.0];
    s.screen.wheel_at = [0.75, 0.5];
    let before = json!({"kind":"scroll","x":0.25,"y":0.125,"dx":0,"dy":3});
    let after = json!({"kind":"scroll","x":0.75,"y":0.5,"dx":0,"dy":-2});
    let mut expected = Vec::new();
    for input in [before, click, after] {
        let finished = request(&s, Ask::Input(json!({})));
        apply(&mut s, finished, Ok(Answer::Sent));
        expected.push(input);
        assert_eq!(sent_inputs(&s), expected);
    }
    let finished = request(&s, Ask::Input(json!({})));
    apply(&mut s, finished, Ok(Answer::Sent));
    assert_eq!(sent_inputs(&s), expected);
}

#[test]
fn a_first_read_that_failed_can_be_tried_again() {
    let mut s = State {
        fixture: true,
        ready: true,
        panel: Some(PAGE.into()),
        ..Default::default()
    };
    let first = request(&s, Ask::Computers);
    apply(&mut s, first, Err("offline".into()));
    assert!(s.screen.computers.is_none() && s.screen.failed.is_some());
    s.actions.clear();
    retry(&mut s);
    assert!(s.screen.failed.is_none());
    assert!(matches!(
        s.actions.as_slice(),
        [Action::Screen(r)] if r.ask == Ask::Computers
    ));
}

#[test]
fn wheel_travel_made_while_an_input_was_on_its_way_goes_out_when_it_lands() {
    let mut s = State {
        fixture: true,
        panel: Some(PAGE.into()),
        ..Default::default()
    };
    preload(
        &mut s,
        json!({"computers":[{"id":"mac","screen":true,"control":"human"}]}),
        None,
    );
    (s.screen.sending, s.screen.wheel, s.screen.wheel_at) = (true, [0.0, 35.0], [0.5, 0.25]);
    let request = Request {
        session: 0,
        visit: s.screen.visit,
        computer: "mac".into(),
        ask: Ask::Input(json!({})),
        cancelled: s.screen.cancelled.clone(),
        hurry: s.screen.hurry.clone(),
    };
    apply(&mut s, request, Ok(Answer::Sent));
    let scroll = json!({"kind":"scroll","x":0.5,"y":0.25,"dx":0,"dy":3});
    assert!(matches!(
        s.actions.last(),
        Some(Action::Screen(r)) if r.ask == Ask::Input(scroll)
    ));
    assert_eq!(s.screen.wheel, [0.0, 0.0]);
}

#[test]
fn a_press_on_the_picture_becomes_the_matching_input() {
    let (quick, size) = (Duration::from_millis(80), [800.0, 500.0]);
    let press = |moved: [f32; 2], clicks, held_for, touch| {
        let end = [400.0 + moved[0], 125.0 + moved[1]];
        gesture([400.0, 125.0], end, size, clicks, held_for, touch)
    };
    assert_eq!(
        press([1.0, 2.0], 2, quick, false),
        Some(json!({"kind":"click","x":0.5,"y":0.25,"right":false,"count":2}))
    );
    // Held without moving: the other button, on a phone or with a mouse.
    assert_eq!(press([0.0, 0.0], 1, LONG, true).unwrap()["right"], true);
    // A mouse drags; a finger scrolls, three lines for thirty points, the way it moved.
    assert_eq!(
        press([200.0, 250.0], 1, quick, false),
        Some(json!({"kind":"drag","x":0.5,"y":0.25,"to_x":0.75,"to_y":0.75}))
    );
    assert_eq!(
        press([0.0, -30.0], 1, quick, true),
        Some(json!({"kind":"scroll","x":0.5,"y":0.25,"dx":0,"dy":-3}))
    );
    // Released outside the picture: the drag ends at its edge.
    assert_eq!(press([900.0, 0.0], 1, quick, false).unwrap()["to_x"], 1.0);
    assert_eq!(
        gesture([0.0, 0.0], [0.0, 0.0], [0.0, 0.0], 1, quick, false),
        None
    );
}

#[test]
fn docked_terminal_switches_bots_and_sends_recent_output_to_composer() {
    use base64::Engine;
    use rune::{Env, Runtime};

    let mut s = State {
        developer: true,
        fixture: true,
        ready: true,
        backend_session: Some(1),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Terminal,
        selected: Some("alpha".into()),
        bots: vec![
            json!({"id": "alpha", "name": "Alpha"}),
            json!({"id": "beta", "name": "Beta"}),
        ],
        ..State::default()
    };
    show_bot_docked(&mut s, "alpha");
    assert_eq!(s.panel, None);
    assert!(terminal_active(&s));
    assert_eq!(s.screen.bot.as_ref().unwrap()["id"], "bot:alpha");
    let visit_alpha = s.screen.visit;

    // Re-calling show_bot_docked for the same bot keeps the session alive (same visit).
    show_bot_docked(&mut s, "alpha");
    assert_eq!(s.screen.visit, visit_alpha);

    // Apply terminal output while docked (without PAGE open) and verify mirror captures it.
    let payload = base64::engine::general_purpose::STANDARD
        .encode("error[E0308]: mismatched types\r\n  --> src/main.rs:12\r\n");
    let req = Request {
        session: 1,
        visit: s.screen.visit,
        computer: "bot:alpha".into(),
        ask: Ask::Terminal(json!({"shell": 0, "from": 0})),
        cancelled: s.screen.cancelled.clone(),
        hurry: s.screen.hurry.clone(),
    };
    assert!(apply(
        &mut s,
        req,
        Ok(Answer::Terminal(json!({
            "shell": 3,
            "from": 0,
            "data": payload,
            "next": 50,
            "alive": true
        })))
    ));

    let mut rt = Runtime::new(
        s,
        |s, _| terminal_body(s, &crate::theme::kit(false)),
        (460.0, 560.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("chat-side-terminal-send").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);

    let reply = rt
        .state
        .selected_references()
        .reply
        .expect("clicking send terminal output must stage Selection reply");
    assert_eq!(reply.entry, 0);
    assert_eq!(reply.from, crate::composition::ReplyFrom::Selection);
    assert_eq!(reply.name.as_deref(), Some(tr("终端输出").as_str()));
    assert!(reply.text.contains("mismatched types"));
    assert!(rt.state.composer.focused);

    // Switching selected bot re-attaches docked terminal to the new bot without stealing composer focus.
    rt.state.selected = Some("beta".into());
    sync_docked(&mut rt.state);
    assert_eq!(rt.state.screen.bot.as_ref().unwrap()["id"], "bot:beta");
    assert_ne!(rt.state.screen.visit, visit_alpha);
    assert!(rt.state.composer.focused);
    assert!(!rt.state.screen.term.keyboard.focused);
}

#[test]
fn sync_docked_does_not_steal_composer_focus_or_hijack_fullscreen_page() {
    let mut s = State {
        developer: true,
        fixture: true,
        ready: true,
        backend_session: Some(1),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Terminal,
        selected: Some("alpha".into()),
        bots: vec![json!({"id": "alpha", "name": "Alpha"})],
        ..State::default()
    };
    s.composer.focused = true;
    s.screen.term.keyboard.focused = false;

    // First attach from poll/sync_docked must not steal focus from the chat composer.
    sync_docked(&mut s);
    assert_eq!(s.screen.bot.as_ref().unwrap()["id"], "bot:alpha");
    assert!(s.composer.focused);
    assert!(!s.screen.term.keyboard.focused);
    let visit = s.screen.visit;

    // Repeated poll/sync_docked calls keep the same visit and never steal focus.
    sync_docked(&mut s);
    sync_docked(&mut s);
    assert_eq!(s.screen.visit, visit);
    assert!(s.composer.focused);
    assert!(!s.screen.term.keyboard.focused);

    // Re-calling show_bot_docked for the already-attached bot also does not steal focus.
    show_bot_docked(&mut s, "alpha");
    assert_eq!(s.screen.visit, visit);
    assert!(s.composer.focused);
    assert!(!s.screen.term.keyboard.focused);

    // Full-screen remote screen PAGE must never be hijacked by sync_docked.
    s.panel = Some(PAGE.into());
    s.screen.bot = None;
    s.screen.chosen = Some("mac-1".into());
    let page_visit = s.screen.visit;
    sync_docked(&mut s);
    assert!(s.screen.bot.is_none());
    assert_eq!(s.screen.chosen.as_deref(), Some("mac-1"));
    assert_eq!(s.screen.visit, page_visit);

    // Closing full-screen PAGE and switching away from Terminal tears down docked bot shell.
    s.panel = None;
    sync_docked(&mut s);
    assert_eq!(s.screen.bot.as_ref().unwrap()["id"], "bot:alpha");
    let docked_visit = s.screen.visit;
    s.chat_side_tab = crate::model::ChatSideTab::Changes;
    sync_docked(&mut s);
    assert!(s.screen.bot.is_none());
    assert_ne!(s.screen.visit, docked_visit);
}

#[test]
fn keyboard_works_in_hardware_video_mode_without_jpeg_frame() {
    use rune::{Key, KeyEvent, Mods};
    if TOUCH {
        return;
    }
    let mut s = human();
    assert!(s.screen.frame.is_none());
    let showing = crate::video::Feed::fixture(Some((1920, 1080)));
    s.screen.video = Some(Stream(showing));
    s.screen.sending = true;
    let mut rt = rune::Runtime::new(
        s,
        |s, _| page(s, &crate::theme::kit(false)),
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("screen-picture").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(rt.state.screen.keyboard.focused);
    rt.update(|s, _| s.screen.outbox.clear());
    rt.key(KeyEvent {
        key: Key::Text("v".into()),
        mods: Mods::default(),
    });
    rt.key(KeyEvent {
        key: Key::Command(','),
        mods: Mods {
            cmd: true,
            ..Default::default()
        },
    });
    rt.frame(2.0);
    assert_eq!(
        Vec::from(rt.state.screen.outbox.clone()),
        [
            json!({"kind": "text", "text": "v"}),
            json!({"kind": "key", "key": "cmd+comma"}),
        ]
    );
}

#[test]
fn mac_win_modifier_mapping_swaps_cmd_and_ctrl_across_oses_and_respects_toggle() {
    use rune::{Key, KeyEvent, Mods};
    let cmd = Mods {
        cmd: true,
        ..Default::default()
    };
    let ctrl = Mods {
        ctrl: true,
        ..Default::default()
    };
    let target = if cfg!(target_os = "macos") {
        "windows"
    } else {
        "macos"
    };
    let mapped = pressed_with(
        &KeyEvent {
            key: Key::Command('c'),
            mods: if cfg!(target_os = "macos") { cmd } else { ctrl },
        },
        StickyMods::default(),
        true,
        Some(target),
    );
    let expected_mapped = if cfg!(target_os = "macos") {
        "ctrl+c"
    } else {
        "cmd+c"
    };
    assert_eq!(mapped, Some(json!({"kind": "key", "key": expected_mapped})));

    // Raw passthrough keeps the original modifier unchanged.
    let raw = pressed_with(
        &KeyEvent {
            key: Key::Command('c'),
            mods: cmd,
        },
        StickyMods::default(),
        false,
        Some(target),
    );
    assert_eq!(raw, Some(json!({"kind": "key", "key": "cmd+c"})));
}

#[test]
fn pointer_move_coalesces_and_live_drag_sends_down_move_up() {
    let mut s = human();
    // Multiple moves while in-flight coalesce to only the latest coordinate (never backing up outbox).
    s.screen.sending = true;
    queue_move(&mut s, 0.1, 0.1, None);
    queue_move(&mut s, 0.4, 0.5, None);
    queue_move(&mut s, 0.8, 0.9, None);
    assert!(s.screen.outbox.is_empty());
    assert_eq!(s.screen.pending_move, Some([0.8, 0.9]));
    s.screen.sending = false;
    pump(&mut s);
    assert_eq!(
        sent_inputs(&s),
        [json!({"kind": "move", "x": 0.8_f32, "y": 0.9_f32})]
    );

    // Live drag on desktop picture emits mouse_down -> coalesced move -> mouse_up.
    if TOUCH {
        return;
    }
    let mut s = human();
    crate::fixtures::screen(&mut s);
    s.screen.sending = true;
    let mut rt = rune::Runtime::new(
        s,
        |s, _| page(s, &crate::theme::kit(false)),
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("screen-picture").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    rt.frame(1.0);
    let kinds: Vec<&str> = rt
        .state
        .screen
        .outbox
        .iter()
        .filter_map(|v| v["kind"].as_str())
        .collect();
    assert_eq!(kinds, ["mouse_down", "mouse_up"]);
    assert_eq!(rt.state.screen.outbox[0]["button"], "left");
    assert_eq!(rt.state.screen.outbox[1]["button"], "left");
}

#[test]
fn quality_and_display_switch_propagate_to_stream_and_pointer_inputs() {
    let mut s = human();
    s.fixture = false;
    s.backend_session = Some(0);
    let displays = request(&s, Ask::Displays);
    apply(
        &mut s,
        displays,
        Ok(Answer::Displays(parse_displays(&json!({
            "displays": [
                {"id": 1, "name": "Built-in", "width": 2560, "height": 1600, "primary": true},
                {"id": 2, "name": "Studio Display", "width": 5120, "height": 2880, "primary": false}
            ]
        })))),
    );
    assert_eq!(s.screen.displays.len(), 2);

    let screen_asks = |s: &State| -> Vec<Ask> {
        s.actions
            .iter()
            .filter_map(|a| match a {
                Action::Screen(r) => Some(r.ask.clone()),
                Action::Scoped { action, .. } => match action.as_ref() {
                    Action::Screen(r) => Some(r.ask.clone()),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    };

    s.actions.clear();
    select_quality(&mut s, Quality::Original);
    assert_eq!(s.screen.quality, Quality::Original);
    if !crate::video::codecs().is_empty() {
        assert!(screen_asks(&s).iter().any(|ask| matches!(
            ask,
            Ask::Video {
                quality: Quality::Original,
                display: None,
                ..
            }
        )));
    }

    s.actions.clear();
    select_display(&mut s, "2".into());
    assert_eq!(s.screen.selected_display.as_deref(), Some("2"));
    if !crate::video::codecs().is_empty() {
        assert!(screen_asks(&s).iter().any(|ask| matches!(
            ask,
            Ask::Video {
                quality: Quality::Original,
                display: Some(d),
                ..
            } if d == "2"
        )));
    }

    // Pointer input carries the selected display id; modified clicks emit mouse_down + mouse_up.
    s.actions.clear();
    let display = s.screen.selected_display.clone();
    for ev in click_inputs(0.5, 0.5, false, 1, &[], display.as_deref()) {
        send(&mut s, ev);
    }
    assert_eq!(
        screen_asks(&s),
        [Ask::Input(
            json!({"kind": "click", "x": 0.5_f32, "y": 0.5_f32, "right": false, "count": 1, "display": "2"})
        )]
    );
    let mod_click = click_inputs(0.5, 0.5, false, 1, &["cmd"], display.as_deref());
    assert_eq!(
        mod_click,
        [
            json!({"kind": "mouse_down", "x": 0.5_f32, "y": 0.5_f32, "button": "left", "modifiers": ["cmd"], "display": "2"}),
            json!({"kind": "mouse_up", "x": 0.5_f32, "y": 0.5_f32, "button": "left", "modifiers": ["cmd"], "display": "2"}),
        ]
    );
}

#[test]
fn stats_hud_lock_confirm_zoom_and_mobile_trackpad_work() {
    let mut s = human();
    let showing = crate::video::Feed::fixture(Some((1920, 1080)));
    s.screen.video = Some(Stream(showing));
    s.screen.rtt_ms = Some(18);
    s.screen.displays = vec![
        DisplayInfo {
            id: "main".into(),
            name: "Main".into(),
            width: 1920,
            height: 1080,
            primary: true,
        },
        DisplayInfo {
            id: "2".into(),
            name: "Side".into(),
            width: 1920,
            height: 1080,
            primary: false,
        },
    ];
    s.screen.confirm_lock = true;

    // Zoom coordinate mapping maps viewport point through pan and scale accurately.
    let [nx, ny] = at_zoomed(100.0, 50.0, [400.0, 200.0], 2.0, [-100.0, -50.0]).unwrap();
    assert!((nx - 0.25).abs() < 1e-4 && (ny - 0.25).abs() < 1e-4);
    assert_eq!(
        clamp_pan([-999.0, 20.0], [400.0, 200.0], 2.0),
        [-400.0, 0.0]
    );

    // Render page + overlays and verify HUD pill, display trigger, and lock dialog exist.
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .h_full()
                .child(page(s, &k))
                .children(overlays(s, &k, [980.0, 700.0]))
        },
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("screen-stats-toggle").is_some());
    assert!(rt.find("screen-display-trigger").is_some());
    assert!(rt.find("screen-lock-confirm").is_some());

    // Confirming lock dispatches Ask::Power("lock") and closes the confirm dialog.
    let (x, y) = rt.find("screen-lock-confirm").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(!rt.state.screen.confirm_lock);
    assert!(
        rt.state
            .actions
            .iter()
            .any(|a| matches!(a, Action::Screen(r) if r.ask == Ask::Power("lock")))
    );

    // Mobile sticky modifier combines with shortcut keys.
    rt.update(|s, _| {
        s.actions.clear();
        s.screen.outbox.clear();
        s.screen.sending = false;
        s.screen.sticky.ctrl = true;
        send_shortcut_key(s, "tab");
    });
    assert_eq!(
        sent_inputs(&rt.state),
        [json!({"kind": "key", "key": "ctrl+tab"})]
    );
}

#[test]
fn reset_clears_auto_clipboard_and_clipboard_sync_normalizes_crlf() {
    assert_eq!(
        clipboard_hash("line1\r\nline2"),
        clipboard_hash("line1\nline2")
    );

    let mut s = human();
    s.screen.auto_clipboard = true;
    s.screen.clipboard_in_flight = true;

    // First silent read seeds the remote baseline without overwriting local clipboard.
    let seed_req = request(&s, Ask::ClipboardRead { silent: true });
    assert!(!apply(
        &mut s,
        seed_req,
        Ok(Answer::ClipboardRead {
            text: "line1\nline2".into(),
            silent: true,
        }),
    ));
    assert!(!s.screen.clipboard_in_flight);
    assert_eq!(
        s.screen.last_remote_clipboard,
        Some(clipboard_hash("line1\nline2"))
    );
    assert!(s.screen.pending_local_copy.is_none());

    // Same content with CRLF line endings does not trigger an echo copy.
    s.screen.clipboard_in_flight = true;
    let crlf_req = request(&s, Ask::ClipboardRead { silent: true });
    assert!(!apply(
        &mut s,
        crlf_req,
        Ok(Answer::ClipboardRead {
            text: "line1\r\nline2".into(),
            silent: true,
        }),
    ));
    assert!(!s.screen.clipboard_in_flight);
    assert!(s.screen.pending_local_copy.is_none());

    // A genuine remote change updates baselines and queues a local copy.
    let changed_req = request(&s, Ask::ClipboardRead { silent: true });
    assert!(apply(
        &mut s,
        changed_req,
        Ok(Answer::ClipboardRead {
            text: "updated".into(),
            silent: true,
        }),
    ));
    assert_eq!(s.screen.pending_local_copy.as_deref(), Some("updated"));
    assert_eq!(
        s.screen.last_local_clipboard,
        Some(clipboard_hash("updated"))
    );

    // Resetting clears auto_clipboard and all clipboard sync state so nothing leaks across sessions.
    s.screen.clipboard_in_flight = true;
    reset(&mut s);
    assert!(!s.screen.auto_clipboard);
    assert!(!s.screen.clipboard_in_flight);
    assert!(s.screen.last_local_clipboard.is_none());
    assert!(s.screen.last_remote_clipboard.is_none());
    assert!(s.screen.pending_local_copy.is_none());
}

#[test]
fn suspend_input_clears_upload_ping_and_clipboard_and_failed_ask_does_not_wedge() {
    // When ask() cannot dispatch (no backend session and not fixture), upload stays None.
    let mut s = human();
    s.fixture = false;
    s.backend_session = None;
    queue_upload_files(&mut s, vec![PathBuf::from("report.pdf")]);
    assert!(s.screen.upload.is_none());
    assert_eq!(s.screen.upload_seen_bytes, 0);

    // When ask() succeeds, suspend_input() clears upload, ping_in_flight, and clipboard_in_flight.
    let mut s = human();
    queue_upload_files(&mut s, vec![PathBuf::from("report.pdf")]);
    assert!(s.screen.upload.is_some());
    s.screen.upload_seen_bytes = 512;
    s.screen.ping_in_flight = true;
    s.screen.clipboard_in_flight = true;
    suspend_input(&mut s);
    assert!(s.screen.upload.is_none());
    assert_eq!(s.screen.upload_seen_bytes, 0);
    assert!(!s.screen.ping_in_flight);
    assert!(!s.screen.clipboard_in_flight);
}

#[test]
fn a_press_without_an_answer_is_let_go_of() {
    let mut s = human();
    let button = |kind, x| mouse_button_input(kind, x, 0.6, "left", &["shift"], None);
    let down = button("mouse_down", 0.4);
    send(&mut s, down.clone());
    // The drag went on meanwhile, and its release waits.
    s.screen.drag_active = true;
    s.screen.outbox.push_back(button("mouse_up", 0.9));
    s.actions.clear();
    let asked = request(&s, Ask::Input(down));
    apply(&mut s, asked, Err("no answer".into()));
    assert_eq!(sent_inputs(&s), [button("mouse_up", 0.4)]);
    assert!(!s.screen.drag_active && s.screen.outbox.is_empty());
}

#[test]
fn release_active_drag_emits_mouse_up_on_display_switch_and_leave() {
    // Switching displays while dragging emits mouse_up on the previous display.
    let mut s = human();
    s.screen.selected_display = Some("2".into());
    s.screen.drag_active = true;
    s.screen.drag_button = Some("middle");
    s.screen.drag_mods = vec!["shift"];
    s.screen.drag_pos = [0.4, 0.6];
    s.screen.sending = true;
    select_display(&mut s, "1".into());
    assert!(!s.screen.drag_active);
    assert!(s.screen.drag_button.is_none());
    assert!(s.screen.drag_mods.is_empty());
    assert_eq!(
        sent_inputs(&s),
        [json!({
            "kind": "mouse_up",
            "x": 0.4_f32,
            "y": 0.6_f32,
            "button": "middle",
            "modifiers": ["shift"],
            "display": "2"
        })]
    );

    // Leaving while trackpad-dragging (even after panel closed) emits an uncancelled mouse_up
    // before Ask::Control(false).
    let mut s = human();
    s.screen.trackpad_mode = true;
    s.screen.trackpad_dragging = true;
    s.screen.cursor = [0.25, 0.75];
    s.panel = None;
    s.actions.clear();
    leave(&mut s);
    assert!(!s.screen.trackpad_dragging);
    let expected_up = Ask::Input(json!({
        "kind": "mouse_up",
        "x": 0.25_f32,
        "y": 0.75_f32,
        "button": "left"
    }));
    let up = s.actions.iter().find_map(|action| match action {
        Action::Screen(req) if req.ask == expected_up => Some(req),
        _ => None,
    });
    let up = up.expect("leave() must emit mouse_up for active trackpad drag");
    assert!(!up.cancelled.load(Ordering::Acquire));
    assert!(
        s.actions
            .iter()
            .any(|action| matches!(action, Action::Screen(r) if r.ask == Ask::Control(false)))
    );
}

#[test]
fn upload_percentage_fits_beside_a_long_name() {
    for name in [
        "report.pdf".to_owned(),
        format!("{}.pdf", "report".repeat(32)),
    ] {
        let mut s = human();
        let upload = UploadProgress::new(name, 4);
        upload.sent_bytes.store(3, Ordering::Release);
        s.screen.upload = Some(upload);
        let mut rt = rune::Runtime::new(
            s,
            |s, _| {
                col()
                    .w_full()
                    .children(controls::transfer_banner(s, &crate::theme::kit(false)))
            },
            (280.0, 80.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let progress = rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some("75%"))
            .expect("the percentage needs room of its own");
        let [left, _, width, _] = progress.rect;
        assert!(left > 0.0 && width > 0.0 && left + width <= 280.5);
    }
}

#[test]
fn upload_preflight_rejects_oversized_file_and_virtual_cursor_respects_zoom_pan() {
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("small.txt");
    let big = dir.path().join("big.bin");
    std::fs::write(&small, b"hello").unwrap();
    std::fs::write(&big, [0u8; 32]).unwrap();
    let ok = prepare_upload_files(std::slice::from_ref(&small), 16).unwrap();
    assert_eq!(ok.0.len(), 1);
    assert_eq!(ok.1, 5);
    assert!(prepare_upload_files(&[small, big], 16).is_err());

    // Virtual cursor maps normalized cursor through zoom and pan to match at_zoomed.
    let zoomed = controls::virtual_cursor_pos([0.25, 0.25], [400.0, 200.0], 2.0, [-100.0, -50.0]);
    let pos = zoomed.unwrap();
    assert!((pos[0] - 93.0).abs() < 1e-4 && (pos[1] - 43.0).abs() < 1e-4);
    let unzoomed = controls::virtual_cursor_pos([0.5, 0.5], [400.0, 200.0], 1.0, [0.0, 0.0]);
    let pos = unzoomed.unwrap();
    assert!((pos[0] - 193.0).abs() < 1e-4 && (pos[1] - 93.0).abs() < 1e-4);
}

#[test]
fn valid_accepts_virtual_bot_ids_and_rejects_malformed_ids() {
    assert!(valid("virtual:bot-1"));
    assert!(valid("virtual:bot_42"));
    assert!(valid("mac-1"));
    assert!(is_virtual("virtual:bot-1"));
    assert!(!is_virtual("mac-1"));

    assert!(!valid("virtual:"));
    assert!(!valid("virtual:a/b"));
    assert!(!valid("virtual:a b"));
    assert!(!valid("foo:bar"));
    assert!(!valid(""));
}

#[test]
fn virtual_browser_skips_video_displays_ping_and_drives_takeover_and_url_navigation() {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    let mut s = State {
        developer: false,
        fixture: false,
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        bots: vec![json!({"id": "bot-1", "name": "Personal"})],
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:bot-1",
            "url": "https://example.com/start",
            "title": "Example",
            "held": false,
            "can_go_back": true,
            "can_go_forward": false,
        })),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        ..State::default()
    };

    show_virtual_browser_docked(&mut s, "bot-1");
    assert!(browser_active(&s));
    assert!(for_virtual(&s));
    assert_eq!(s.panel, None);

    // Must only request Ask::Frame (no Ask::Video, Ask::Displays, Ask::Ping).
    let asks: Vec<Ask> = s
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Screen(r) => Some(r.ask.clone()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Screen(r) => Some(r.ask.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert!(asks.iter().any(|a| matches!(a, Ask::Frame { .. })));
    assert!(!asks.iter().any(|a| matches!(a, Ask::Video { .. })));
    assert!(!asks.iter().any(|a| matches!(a, Ask::Displays)));
    assert!(!asks.iter().any(|a| matches!(a, Ask::Ping)));

    // Unchanged watching frame schedules next poll at VIRTUAL_WATCHING (350ms).
    s.actions.clear();
    let frame_req = Request {
        session: 1,
        visit: s.screen.visit,
        computer: "virtual:bot-1".into(),
        ask: Ask::Frame {
            seen: String::new(),
            wait: Duration::ZERO,
            streamed: false,
            display: None,
        },
        cancelled: s.screen.cancelled.clone(),
        hurry: s.screen.hurry.clone(),
    };
    assert!(apply(
        &mut s,
        frame_req,
        Ok(Answer::VirtualFrame {
            mark: "m1".into(),
            picture: None,
            state: json!({
                "active": true,
                "url": "https://example.com/page",
                "title": "Page",
                "held": false,
                "can_go_back": true,
                "can_go_forward": false,
            }),
        }),
    ));
    assert_eq!(s.screen.browser.url, "https://example.com/page");
    assert!(s.actions.iter().any(|a| match a {
        Action::Screen(r) => matches!(
            r.ask,
            Ask::Frame { wait, streamed: false, .. } if wait == VIRTUAL_WATCHING
        ),
        Action::Scoped { action, .. } => matches!(
            action.as_ref(),
            Action::Screen(r) if matches!(r.ask, Ask::Frame { wait, streamed: false, .. } if wait == VIRTUAL_WATCHING)
        ),
        _ => false,
    }));

    // Poll must NOT dispatch Ask::Ping for virtual browser.
    s.actions.clear();
    let mut tx = rune::Tx::default();
    let _ = poll(&mut s, &mut tx);
    assert!(s.actions.is_empty());

    // Render docked browser UI while watching: shows watch hint & takeover button.
    let mut rt = Runtime::new(
        s,
        |s, _| browser_body(s, &crate::theme::kit(false)),
        (460.0, 560.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(rt.find("virtual-browser-watch-hint").is_none());
    assert!(rt.find("virtual-browser-takeover").is_some());
    assert!(rt.elements().iter().any(|e| {
        e.help.as_deref()
            == Some(tr("Bot 正在操作虚拟浏览器，点「接管操作」可手动登录或处理验证").as_str())
    }));
    assert!(rt.find("virtual-browser-url-readonly").is_some());
    assert!(rt.find("virtual-browser-url").is_none());

    // Clicking takeover button dispatches Ask::Control(true) for virtual:bot-1.
    let (tx_x, tx_y) = rt.find("virtual-browser-takeover").unwrap();
    rt.pointer_down(tx_x, tx_y);
    rt.pointer_up(tx_x, tx_y);
    rt.frame(1.0);
    let control_req = rt
        .state
        .actions
        .iter()
        .find_map(|a| match a {
            Action::Screen(r) if r.ask == Ask::Control(true) => Some(r.clone()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Screen(r) if r.ask == Ask::Control(true) => Some(r.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("clicking takeover must dispatch Ask::Control(true)");
    assert_eq!(control_req.computer, "virtual:bot-1");

    // Apply control takeover response: held becomes true, URL becomes editable, watch hint disappears.
    rt.update(|s, _| {
        s.actions.clear();
        apply(
            s,
            control_req,
            Ok(Answer::Computers(json!({
                "ok": true,
                "held": true,
                "control": "human",
                "computers": [{
                    "id": "virtual:bot-1",
                    "os": "virtual",
                    "screen": true,
                    "terminal": false,
                    "control": "human",
                    "url": "https://example.com/page",
                    "title": "Page",
                    "can_go_back": true,
                    "can_go_forward": false,
                }]
            }))),
        );
    });
    rt.frame(2.0);
    assert!(rt.state.screen.browser.held);
    assert!(can_input(&rt.state));
    assert!(rt.find("virtual-browser-watch-hint").is_none());
    assert!(rt.find("virtual-browser-url").is_some());

    // Held frame schedules next poll at VIRTUAL_HELD (150ms).
    rt.update(|s, _| {
        s.actions.clear();
        let req = Request {
            session: 1,
            visit: s.screen.visit,
            computer: "virtual:bot-1".into(),
            ask: Ask::Frame {
                seen: "m1".into(),
                wait: Duration::ZERO,
                streamed: false,
                display: None,
            },
            cancelled: s.screen.cancelled.clone(),
            hurry: s.screen.hurry.clone(),
        };
        apply(
            s,
            req,
            Ok(Answer::VirtualFrame {
                mark: "m1".into(),
                picture: None,
                state: json!({"active": true, "held": true}),
            }),
        );
    });
    assert!(rt.state.actions.iter().any(|a| match a {
        Action::Screen(r) => matches!(
            r.ask,
            Ask::Frame { wait, .. } if wait == VIRTUAL_HELD
        ),
        Action::Scoped { action, .. } => matches!(
            action.as_ref(),
            Action::Screen(r) if matches!(r.ask, Ask::Frame { wait, .. } if wait == VIRTUAL_HELD)
        ),
        _ => false,
    }));

    // Typing a bare domain into the URL bar and pressing Enter auto-prepends https://
    // and dispatches Ask::Browser({"action": "navigate", "url": "https://docs.rs"}).
    rt.update(|s, _| {
        s.actions.clear();
        s.screen.browser.url_draft = rune::TextEdit::new("docs.rs");
        s.screen.browser.url_draft.focused = true;
    });
    rt.frame(3.0);
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    });
    rt.frame(4.0);
    let nav_req = rt
        .state
        .actions
        .iter()
        .find_map(|a| match a {
            Action::Screen(r) if matches!(r.ask, Ask::Browser(_)) => Some(r.clone()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Screen(r) if matches!(r.ask, Ask::Browser(_)) => Some(r.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("pressing Enter in URL bar must dispatch Ask::Browser navigate");
    assert_eq!(nav_req.computer, "virtual:bot-1");
    assert_eq!(
        nav_req.ask,
        Ask::Browser(json!({"action": "navigate", "url": "https://docs.rs"}))
    );

    // Pop-out opens screen::PAGE with virtual:bot-1 selected.
    let (px, py) = rt.find("virtual-browser-popout").unwrap();
    rt.pointer_down(px, py);
    rt.pointer_up(px, py);
    rt.frame(5.0);
    assert_eq!(rt.state.panel.as_deref(), Some(PAGE));
    assert_eq!(rt.state.screen.chosen.as_deref(), Some("virtual:bot-1"));
    assert!(for_virtual(&rt.state));
    assert!(rt.state.screen.browser.held);
}

#[test]
fn virtual_frame_body_omits_watching_flag() {
    let body = virtual_frame_body("mark-1");
    assert_eq!(body, json!({"seen": "mark-1"}));
    assert!(body.get("watching").is_none());
}

#[cfg(unix)]
#[test]
fn virtual_browser_fetch_omits_watching_and_returns_virtual_frame() {
    use std::{
        fs,
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, mpsc},
        thread,
    };

    let home = std::env::temp_dir().join(format!(
        "genmubot-virtual-fetch-fixture-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&home).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (server, session) = crate::controller::tests::ready_backend(port, &home);
    let mut api = Api::new(port, server.clone(), Some(session));
    api.csrf = "synthetic-virtual-csrf".into();
    let (body_tx, body_rx) = mpsc::channel();
    let http = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let body_start = loop {
            let n = stream.read(&mut chunk).unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let content_length = {
            let headers = String::from_utf8_lossy(&buf[..body_start]);
            headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0)
        };
        while buf.len() < body_start + content_length {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let raw_body = buf[body_start..body_start + content_length].to_vec();
        body_tx.send(raw_body).unwrap();
        let reply = r#"{"mark":"m2","active":true,"url":"https://example.com","held":false}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply.len(),
            reply
        )
        .unwrap();
    });
    let req = Request {
        session,
        visit: 1,
        computer: "virtual:bot-1".into(),
        ask: Ask::Frame {
            seen: "m1".into(),
            wait: Duration::ZERO,
            streamed: false,
            display: None,
        },
        cancelled: Arc::default(),
        hurry: Arc::default(),
    };
    let answer = fetch(&api, &req).expect("virtual browser frame fetch must succeed");
    let sent_body: Value = serde_json::from_slice(&body_rx.recv().unwrap()).unwrap();
    http.join().unwrap();
    server.quit();
    fs::remove_dir_all(home).unwrap();

    assert_eq!(sent_body, json!({"seen": "m1"}));
    assert!(sent_body.get("watching").is_none());
    match answer {
        Answer::VirtualFrame { mark, state, .. } => {
            assert_eq!(mark, "m2");
            assert_eq!(state["url"], "https://example.com");
        }
        other => panic!("expected Answer::VirtualFrame, got {other:?}"),
    }
}

#[test]
fn popout_preserves_active_takeover_and_isolates_different_browser_state() {
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:bot-1",
            "url": "https://example.com/app",
            "title": "App",
            "held": true,
        })),
        ..State::default()
    };
    show_virtual_browser_docked(&mut s, "bot-1");
    s.screen.drag_active = true;
    s.screen.drag_button = Some("left");
    s.screen.drag_pos = [0.25, 0.5];
    s.actions.clear();
    let old_cancelled = s.screen.cancelled.clone();

    popout_virtual_browser(&mut s);

    assert!(old_cancelled.load(Ordering::Acquire));
    assert_eq!(s.panel.as_deref(), Some(PAGE));
    assert_eq!(s.screen.chosen.as_deref(), Some("virtual:bot-1"));
    assert!(s.screen.browser.held);
    assert_eq!(
        s.screen
            .virtual_dock
            .as_ref()
            .and_then(|v| v["control"].as_str()),
        Some("human")
    );
    let asks: Vec<Ask> = s
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Screen(r) => Some(r.ask.clone()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Screen(r) => Some(r.ask.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert!(
        !asks.iter().any(|a| matches!(a, Ask::Control(false))),
        "popout of the same virtual browser must not revoke takeover"
    );
    assert!(
        asks.iter()
            .any(|a| matches!(a, Ask::Input(v) if v["kind"] == "mouse_up")),
        "popout must release active drag"
    );
    assert!(asks.contains(&Ask::Computers));
    assert!(asks.iter().any(|a| matches!(a, Ask::Frame { .. })));

    // Opening a different virtual browser must release the first one and not clone its URL/held state.
    s.actions.clear();
    open_virtual_browser_page(&mut s, "bot-2");
    assert_eq!(s.screen.chosen.as_deref(), Some("virtual:bot-2"));
    assert_eq!(s.screen.browser.surface_id, "virtual:bot-2");
    assert!(!s.screen.browser.held);
    assert!(s.screen.browser.url.is_empty());
    assert!(s.actions.iter().any(|a| match a {
        Action::Screen(r) => r.computer == "virtual:bot-1" && r.ask == Ask::Control(false),
        Action::Scoped { action, .. } => match action.as_ref() {
            Action::Screen(r) => r.computer == "virtual:bot-1" && r.ask == Ask::Control(false),
            _ => false,
        },
        _ => false,
    }));
}

#[test]
fn show_releases_docked_virtual_browser_takeover_and_drag_before_clearing() {
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:bot-1",
            "url": "https://example.com",
            "held": true,
        })),
        ..State::default()
    };
    show_virtual_browser_docked(&mut s, "bot-1");
    s.screen.drag_active = true;
    s.screen.drag_button = Some("left");
    s.screen.drag_pos = [0.4, 0.4];
    s.actions.clear();

    show(&mut s);

    assert_eq!(s.panel.as_deref(), Some(PAGE));
    assert!(s.screen.virtual_dock.is_none());
    assert!(s.screen.browser.surface_id.is_empty());
    let screen_reqs: Vec<Request> = s
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Screen(r) => Some(r.clone()),
            Action::Scoped { action, .. } => match action.as_ref() {
                Action::Screen(r) => Some(r.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert!(
        screen_reqs.iter().any(|r| r.computer == "virtual:bot-1"
            && matches!(&r.ask, Ask::Input(v) if v["kind"] == "mouse_up")),
        "show() must release active drag on the docked virtual browser"
    );
    assert!(
        screen_reqs
            .iter()
            .any(|r| r.computer == "virtual:bot-1" && r.ask == Ask::Control(false)),
        "show() must release active takeover before clearing virtual_dock"
    );
    assert!(screen_reqs.iter().any(|r| r.ask == Ask::Computers));
}

#[test]
fn going_back_while_the_address_is_edited_lets_it_follow_the_page_again() {
    use rune::{Env, Runtime};
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:bot-1",
            "url": "https://example.com/page",
            "held": true,
            "can_go_back": true,
        })),
        ..State::default()
    };
    show_virtual_browser_docked(&mut s, "bot-1");
    s.screen.browser.url_draft.focused = true;
    let mut rt = Runtime::new(
        s,
        |s, _| browser_body(s, &crate::theme::kit(false)),
        (460.0, 560.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let (x, y) = rt.find("virtual-browser-back").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert!(rt.state.screen.browser.navigating);
    rt.update(|s, _| {
        let page = json!({"url": "https://example.com/"});
        s.screen.browser.apply_meta(&page)
    });
    assert_eq!(
        rt.state.screen.browser.url_draft.text,
        "https://example.com/"
    );
}

#[test]
fn browser_error_resets_url_draft_and_lease_expiry_suspends_in_flight_inputs() {
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:bot-1",
            "url": "https://good.example",
            "held": true,
        })),
        ..State::default()
    };
    show_virtual_browser_docked(&mut s, "bot-1");
    s.actions.clear();

    // While navigating, duplicate submit_url / nav_action calls are ignored.
    s.screen.browser.url_draft = rune::TextEdit::new("https://bad.example");
    s.screen.browser.url_draft.focused = true;
    browser::submit_url(&mut s);
    assert!(s.screen.browser.navigating);
    assert_eq!(s.actions.len(), 1);
    browser::submit_url(&mut s);
    browser::nav_action(&mut s, "reload");
    assert_eq!(s.actions.len(), 1);

    // Failed Ask::Browser clears navigating and restores url_draft to last confirmed url.
    let nav_req = match s.actions.pop().unwrap() {
        Action::Screen(r) => r,
        Action::Scoped { action, .. } => match *action {
            Action::Screen(r) => r,
            _ => panic!("expected Action::Screen"),
        },
        _ => panic!("expected Action::Screen"),
    };
    assert!(apply(&mut s, nav_req, Err("blocked url".into())));
    assert!(!s.screen.browser.navigating);
    assert!(!s.screen.browser.url_draft.focused);
    assert_eq!(s.screen.browser.url_draft.text, "https://good.example");
    assert_eq!(s.error.as_deref(), Some("blocked url"));

    // Lease-expiry VirtualFrame cancels in-flight inputs, resets sending & url_draft focus.
    s.screen.sending = true;
    s.screen.browser.url_draft = rune::TextEdit::new("https://typing.example");
    s.screen.browser.url_draft.focused = true;
    let before_visit = s.screen.visit;
    let before_cancelled = s.screen.cancelled.clone();
    let frame_req = Request {
        session: 1,
        visit: before_visit,
        computer: "virtual:bot-1".into(),
        ask: Ask::Frame {
            seen: "m1".into(),
            wait: Duration::ZERO,
            streamed: false,
            display: None,
        },
        cancelled: before_cancelled.clone(),
        hurry: s.screen.hurry.clone(),
    };
    assert!(apply(
        &mut s,
        frame_req,
        Ok(Answer::VirtualFrame {
            mark: "m2".into(),
            picture: None,
            state: json!({
                "active": true,
                "url": "https://bot-moved.example",
                "held": false,
            }),
        }),
    ));
    assert!(before_cancelled.load(Ordering::Acquire));
    assert_eq!(s.screen.visit, before_visit + 1);
    assert!(!s.screen.sending);
    assert!(!s.screen.input_blocked);
    assert!(!s.screen.browser.held);
    assert!(!s.screen.browser.url_draft.focused);
    assert_eq!(s.screen.browser.url_draft.text, "https://bot-moved.example");
}

#[test]
fn a_docked_browser_takes_input_again_after_a_refused_one() {
    let mut s = State {
        ready: true,
        backend_session: Some(1),
        selected: Some("bot-1".into()),
        chat_side: true,
        chat_side_tab: crate::model::ChatSideTab::Browser,
        virtual_browser: Some(json!({
            "active": true,
            "surface_id": "virtual:bot-1",
            "held": true,
        })),
        ..State::default()
    };
    show_virtual_browser_docked(&mut s, "bot-1");
    let picture = Ask::Frame {
        seen: String::new(),
        wait: Duration::ZERO,
        streamed: false,
        display: None,
    };
    for ask in [Ask::Input(json!({"kind":"click"})), picture] {
        let refused = Request {
            session: 1,
            computer: "virtual:bot-1".into(),
            ..request(&s, ask)
        };
        s.screen.retried = true;
        s.actions.clear();
        apply(&mut s, refused, Err("the page opened a dialog".into()));
        let state = match s.actions.pop() {
            Some(Action::Screen(request)) => request,
            Some(Action::Scoped { action, .. }) => match *action {
                Action::Screen(request) => request,
                _ => panic!("expected Action::Screen"),
            },
            _ => panic!("must ask how the browser stands"),
        };
        assert_eq!(state.ask, Ask::Computers);
        let listed = json!({"computers":[{"id":"virtual:bot-1","os":"virtual","control":"human"}]});
        apply(&mut s, state, Ok(Answer::Computers(listed)));
        if s.screen.failed.is_some() {
            retry(&mut s);
        }
        assert!(can_input(&s) && s.screen.watching);
    }
}

#[test]
fn remote_audio_toggle_enables_stream_mutes_without_reconnect_and_resets_cleanly() {
    let mut s = human();
    s.fixture = false;
    s.backend_session = Some(0);
    assert!(!s.screen.audio_enabled);
    assert!(!s.screen.audio_muted);

    // Video-only request omits "audio" so non-audio streams stay untouched.
    let body_off = video_stream_body(Quality::Hd, None, false);
    assert!(body_off.get("audio").is_none());
    let body_on = video_stream_body(Quality::Hd, Some("2"), true);
    if crate::video::audio::supported() {
        assert_eq!(body_on["audio"], json!(true));
    } else {
        assert!(body_on.get("audio").is_none());
    }
    assert_eq!(body_on["display"], json!("2"));

    // First toggle opts in and reconnects the video stream with audio: true on supported platforms.
    s.actions.clear();
    toggle_audio(&mut s);
    if crate::video::audio::supported() {
        assert!(s.screen.audio_enabled);
        assert!(!s.screen.audio_muted);
        if !crate::video::codecs().is_empty() {
            let asks: Vec<Ask> = s
                .actions
                .iter()
                .filter_map(|a| match a {
                    Action::Screen(r) => Some(r.ask.clone()),
                    Action::Scoped { action, .. } => match action.as_ref() {
                        Action::Screen(r) => Some(r.ask.clone()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            assert!(
                asks.iter()
                    .any(|ask| matches!(ask, Ask::Video { audio: true, .. }))
            );
        }
    } else {
        assert!(!s.screen.audio_enabled);
        assert!(s.actions.is_empty());
    }

    // Attach an active feed and verify subsequent clicks mute/unmute without reconnecting.
    let showing = crate::video::Feed::fixture(Some((1920, 1080)));
    showing.set_audio_active_for_test(true);
    s.screen.video = Some(Stream(showing.clone()));
    s.actions.clear();

    if crate::video::audio::supported() {
        toggle_audio(&mut s);
        assert!(s.screen.audio_enabled);
        assert!(s.screen.audio_muted);
        assert!(showing.audio_muted());
        assert!(
            s.actions.is_empty(),
            "muting must not reconnect the video stream"
        );

        toggle_audio(&mut s);
        assert!(s.screen.audio_enabled);
        assert!(!s.screen.audio_muted);
        assert!(!showing.audio_muted());
        assert!(
            s.actions.is_empty(),
            "unmuting must not reconnect the video stream"
        );
    }

    // Render toolbar & stats HUD pill with active audio indicator.
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col().w_full().h_full().child(page(s, &k))
        },
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    if !crate::video::codecs().is_empty() && crate::video::audio::supported() {
        assert!(rt.find("screen-audio-toggle").is_some());
    } else {
        assert!(rt.find("screen-audio-toggle").is_none());
    }
    let stats_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("screen-stats-toggle"))
        .expect("stats HUD pill must render");
    assert!(
        stats_el
            .label
            .as_deref()
            .is_some_and(|label| label.contains(&tr("音频"))),
        "stats pill must show audio indicator when audio_active is true: {:?}",
        stats_el.label
    );

    // Resetting clears both audio_enabled and audio_muted.
    rt.update(|s, _| {
        s.screen.audio_enabled = true;
        s.screen.audio_muted = true;
        reset(s);
    });
    assert!(!rt.state.screen.audio_enabled);
    assert!(!rt.state.screen.audio_muted);
}

#[test]
fn mobile_zoom_keys_are_named_for_screen_readers() {
    let mut rt = rune::Runtime::new(
        human(),
        |s, _| controls::toolbar(s, &crate::theme::kit(false), true),
        (390.0, 200.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let elements = rt.elements();
    for (key, name) in [
        ("screen-zoom-out", "缩小视图"),
        ("screen-zoom-in", "放大视图"),
        ("screen-zoom-fit", "适应"),
    ] {
        let el = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} must render on mobile"));
        assert_eq!(el.label.as_deref(), Some(tr(name).as_str()), "{key}");
    }
}

#[test]
fn virtual_browser_url_preedit_counts_as_active_preedit() {
    let mut s = State {
        ready: true,
        fixture: true,
        ..State::default()
    };
    s.screen.browser.held = true;
    s.screen.browser.url = "https://example.com".into();
    s.screen.browser.url_draft = rune::TextEdit::new("https://example.com");
    let mut rt = rune::Runtime::new(
        s,
        |s, _| browser::view(s, &crate::theme::kit(false), false),
        (640.0, 480.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert!(!rt.state.screen.has_active_preedit());
    let (x, y) = rt.find("virtual-browser-url").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.ime(rune::Ime::Preedit("拼写中".into(), None, Vec::new()));
    rt.frame(0.0);
    assert!(rt.state.screen.has_active_preedit());
}

#[test]
fn clipboard_send_requires_takeover_and_in_flight_guard() {
    let mut s = human();
    s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("bot");
    crate::view::toggle_select(&mut s, controls::CLIPBOARD_MENU);
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .h_full()
                .child(page(s, &k))
                .children(overlays(s, &k, [980.0, 700.0]))
        },
        (980.0, 700.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let send_item = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("screen-clip-send"))
        .expect("clipboard send item must render");
    assert!(send_item.disabled);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("接管操作后可用").as_str()))
    );
    rt.update(|s, _| {
        send_clipboard_write(s, "blocked".into());
    });
    assert!(rt.state.actions.is_empty());

    // When control is human and clipboard_in_flight is true, duplicate requests are ignored.
    rt.update(|s, _| {
        s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("human");
        s.screen.clipboard_in_flight = true;
        send_clipboard_write(s, "dup".into());
        request_clipboard_read(s, false);
    });
    assert!(rt.state.actions.is_empty());
}

#[test]
fn a_clipboard_that_did_not_arrive_does_not_bring_the_old_one_back() {
    let read = |s: &mut State, text: &str| {
        let ask = request(s, Ask::ClipboardRead { silent: true });
        let text = text.to_owned();
        apply(s, ask, Ok(Answer::ClipboardRead { text, silent: true }));
    };
    for arrived in [false, true] {
        let mut s = human();
        s.screen.auto_clipboard = true;
        read(&mut s, "theirs");
        send_clipboard_write(&mut s, "mine".into());
        let sent = request(&s, Ask::ClipboardWrite("mine".into()));
        let answer = if arrived {
            Ok(Answer::ClipboardWritten)
        } else {
            Err("too large".into())
        };
        apply(&mut s, sent, answer);
        // What the other computer holds then is no news.
        read(&mut s, if arrived { "mine" } else { "theirs" });
        assert_eq!(s.screen.pending_local_copy, None, "arrived: {arrived}");
        read(&mut s, "theirs, later");
        assert_eq!(
            s.screen.pending_local_copy.as_deref(),
            Some("theirs, later"),
            "arrived: {arrived}"
        );
    }
}

#[test]
fn switching_to_terminal_or_virtual_clears_and_hides_desktop_menus() {
    let mut s = human();
    s.screen.chosen = Some("main".into());
    s.screen.computers = Some(json!({
        "computers": [
            {"id": "main", "name": "Studio", "os": "macos", "installed": true, "online": true, "screen": true, "control": "human"},
            {"id": "linux-1", "name": "Linux", "os": "linux", "online": true, "terminal": true}
        ]
    }));
    crate::view::toggle_select(&mut s, controls::CLIPBOARD_MENU);
    assert!(!overlays(&s, &crate::theme::kit(false), [980.0, 700.0]).is_empty());

    choose(&mut s, "linux-1");
    assert!(!s.edits.contains_key(crate::view::SELECT_OPEN));
    // Even if a screen menu flag were re-opened on a terminal, desktop overlays stay hidden.
    crate::view::toggle_select(&mut s, controls::CLIPBOARD_MENU);
    assert!(overlays(&s, &crate::theme::kit(false), [980.0, 700.0]).is_empty());
}

#[test]
fn lock_confirmation_gates_on_bot_control_and_fits_in_place() {
    let mut s = human();
    s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("bot");
    crate::view::toggle_select(&mut s, controls::ACTIONS_MENU);
    let mut rt = rune::Runtime::new(
        s,
        |s, _| {
            let k = crate::theme::kit(false);
            col()
                .w_full()
                .h_full()
                .child(page(s, &k))
                .children(overlays(s, &k, [400.0, 480.0]))
        },
        (400.0, 480.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let lock_item = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("screen-act-lock"))
        .expect("lock menu item must render");
    assert!(lock_item.disabled);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some(tr("接管操作后可用").as_str()))
    );

    rt.update(|s, _| {
        s.edits.remove(crate::view::SELECT_OPEN);
        s.screen.computers.as_mut().unwrap()["computers"][0]["control"] = json!("human");
        s.screen.confirm_lock = true;
    });
    rt.frame(0.0);
    let confirm_btn = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("screen-lock-confirm"))
        .expect("in-place lock confirm must render");
    assert!(
        confirm_btn.rect[1] + confirm_btn.rect[3] <= 480.0,
        "lock confirm button {:?} must not clip vertically",
        confirm_btn.rect
    );
}

#[test]
fn mobile_typing_submit_keeps_focus_keymap_hides_same_os_and_display_resets_view() {
    let mut s = human();
    let mut edit = rune::TextEdit::new("hello");
    edit.focused = true;
    s.edits.insert(TEXT.into(), edit);
    let mut rt = rune::Runtime::new(
        s,
        |s, _| typing(s, &crate::theme::kit(false)),
        (390.0, 200.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::Enter,
        mods: rune::Mods::default(),
    });
    rt.frame(0.0);
    let kept = rt
        .state
        .edits
        .get(TEXT)
        .expect("mobile typing entry must remain in edits after Enter");
    assert!(kept.text.is_empty());
    assert!(kept.focused);

    // Same-OS session hides Mac<->Win keymap toggle; cross-OS session shows it.
    let same_os = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "windows"
    };
    let cross_os = if cfg!(target_os = "macos") {
        "windows"
    } else {
        "macos"
    };
    for (os, expected) in [(same_os, false), (cross_os, true)] {
        let mut s = human();
        s.screen.computers.as_mut().unwrap()["computers"][0]["os"] = json!(os);
        let mut rt = rune::Runtime::new(
            s,
            |s, _| controls::toolbar(s, &crate::theme::kit(false), false),
            (980.0, 120.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert_eq!(
            rt.find("screen-keymap-toggle").is_some(),
            expected,
            "os={os}"
        );
    }

    // Switching displays resets zoom, pan, pan_mode, and stale frame.
    let mut s = human();
    s.screen.zoom = 2.0;
    s.screen.pan = [-80.0, -40.0];
    s.screen.pan_mode = true;
    s.screen.frame = Some(("old".into(), Pixels::new(), 1.5));
    s.screen.frame_width = 1920;
    select_display(&mut s, "display-2".into());
    assert_eq!(s.screen.zoom, 1.0);
    assert_eq!(s.screen.pan, [0.0, 0.0]);
    assert!(!s.screen.pan_mode);
    assert!(s.screen.frame.is_none());
    assert_eq!(s.screen.frame_width, 0);
}
