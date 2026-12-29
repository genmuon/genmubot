//! The system's own voice: dictating into the composer and reading a message aloud.
//! On a phone its shell does both.
#[cfg(all(target_os = "macos", not(test)))]
use mac as system;
#[cfg(any(target_os = "ios", target_os = "android"))]
use phone as system;
#[cfg(test)]
use quiet as system;
#[cfg(all(windows, not(test)))]
use win as system;

/// Types what the owner says into whatever has the keys.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn listen() {
    system::dictate();
}
/// Reads the words aloud in place of whatever was being read.
pub(crate) fn read(words: &str) {
    system::speak(words);
}
pub(crate) fn stop() {
    system::stop();
}
pub(crate) fn reading() -> bool {
    system::speaking()
}

/// A message's words as it shows them: its Markdown's marks are not text, and code, diffs and
/// diagrams are no good read out.
pub(crate) fn words(message: &str) -> String {
    use rune_kit::markdown::{Block, Inline, Style};
    fn line(inline: &Inline, words: &mut String) {
        // Inline code is drawn between spaces the message doesn't have.
        let padding = |at: &usize| {
            let pads = |(from, to, style): &(u32, u32, Style)| {
                *style == Style::CodePad && (*from as usize..*to as usize).contains(at)
            };
            inline.spans.iter().any(pads)
        };
        let shown = inline.text.char_indices().filter(|(at, _)| !padding(at));
        words.extend(shown.map(|(_, ch)| ch));
        words.push('\n');
    }
    fn say(blocks: &[Block], words: &mut String) {
        for block in blocks {
            match block {
                Block::Para(text) | Block::Heading(_, text) => line(text, words),
                Block::List { items, .. } => items.iter().for_each(|item| say(item, words)),
                Block::Quote(inner) => say(inner, words),
                Block::Table(table) => std::iter::once(&table.head)
                    .chain(&table.rows)
                    .flatten()
                    .for_each(|cell| line(cell, words)),
                Block::Code(_)
                | Block::Diff(_)
                | Block::Mermaid(_)
                | Block::Image { .. }
                | Block::Rule => {}
            }
        }
    }
    let mut words = String::new();
    say(&rune_kit::markdown::parse(message), &mut words);
    words.trim().to_owned()
}

/// Starts the phone's recognizer for this conversation's draft, or ends the one listening.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn dictate(s: &mut crate::model::State, tx: &mut rune::Tx) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if s.pending_dictation.is_some() {
        finish_dictation();
        return;
    }
    let Some(scope) = s.composition_scope().filter(|_| s.ready) else {
        return;
    };
    let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
    let asked = crate::hooks::default_hooks().mobile().ask_state(
        "dictate",
        serde_json::json!({}),
        // The controller handles any workbench reset before it consumes this answer.
        Box::new(move |s, answer| {
            s.actions
                .push(crate::model::Action::Dictated { ticket, answer });
        }),
    );
    s.pending_dictation = asked.then_some((ticket, scope));
    if !asked {
        s.composer.focused = true;
    }
    tx.instant();
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn finish_dictation() {
    crate::hooks::default_hooks().mobile().ask(
        "finish-dictation",
        serde_json::json!({}),
        Box::new(|_| {}),
    );
}

/// The phone's shell speaks (`speak`, answered when the words end or are cut off) and
/// falls silent (`hush`).
#[cfg(any(target_os = "ios", target_os = "android"))]
mod phone {
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Which reading is in the air: 0 for none. A cut-off one's late answer is not the new one's.
    static READING: AtomicU64 = AtomicU64::new(0);
    static NEXT: AtomicU64 = AtomicU64::new(1);

    pub(super) fn speak(text: &str) {
        let this = NEXT.fetch_add(1, Ordering::Relaxed);
        READING.store(this, Ordering::Release);
        let asked = crate::hooks::default_hooks().mobile().ask(
            "speak",
            serde_json::json!({ "text": text }),
            Box::new(move |_| {
                let _ = READING.compare_exchange(this, 0, Ordering::AcqRel, Ordering::Relaxed);
            }),
        );
        if !asked {
            READING.store(0, Ordering::Release);
        }
    }
    pub(super) fn stop() {
        READING.store(0, Ordering::Release);
        crate::hooks::default_hooks()
            .mobile()
            .ask("hush", serde_json::json!({}), Box::new(|_| {}));
    }
    pub(super) fn speaking() -> bool {
        READING.load(Ordering::Acquire) != 0
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod mac {
    use objc2::{
        msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject},
        sel,
    };
    use objc2_foundation::NSString;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "NaturalLanguage", kind = "framework")]
    unsafe extern "C" {}

    thread_local! {
        /// One for the thread the app draws on: a second would talk over the first.
        static VOICE: Option<Retained<AnyObject>> = AnyClass::get(c"AVSpeechSynthesizer")
            // SAFETY: a plain NSObject subclass, made with +new.
            .map(|class| unsafe { msg_send![class, new] });
    }

    /// A voice of the language the words are in; none, for the system's own, when it can't tell.
    pub(super) fn voice_for(text: &str) -> Option<Retained<AnyObject>> {
        // The system guesses wrong on a word or two of plain letters: "OK" comes back Polish.
        if text.is_ascii() && text.split_whitespace().count() < 3 {
            return None;
        }
        let recognizer = AnyClass::get(c"NLLanguageRecognizer")?;
        let voices = AnyClass::get(c"AVSpeechSynthesisVoice")?;
        let text = NSString::from_str(text);
        // SAFETY: class methods: a string to its language's code, and the code to a voice.
        unsafe {
            let language: Option<Retained<NSString>> =
                msg_send![recognizer, dominantLanguageForString: &*text];
            msg_send![voices, voiceWithLanguage: &*language?]
        }
    }
    pub(super) fn speak(text: &str) {
        stop();
        let Some(utterance) = AnyClass::get(c"AVSpeechUtterance") else {
            return;
        };
        let chosen = voice_for(text);
        let text = NSString::from_str(text);
        VOICE.with(|voice| {
            let Some(voice) = voice else {
                return;
            };
            // SAFETY: an utterance of the text, given its voice and handed to the synthesizer.
            unsafe {
                let utterance: Option<Retained<AnyObject>> =
                    msg_send![utterance, speechUtteranceWithString: &*text];
                let Some(utterance) = utterance else {
                    return;
                };
                if let Some(chosen) = &chosen {
                    let _: () = msg_send![&*utterance, setVoice: &**chosen];
                }
                let _: () = msg_send![&**voice, speakUtterance: &*utterance];
            }
        });
    }
    pub(super) fn stop() {
        VOICE.with(|voice| {
            if let Some(voice) = voice {
                // SAFETY: 0 is AVSpeechBoundaryImmediate.
                let _: bool = unsafe { msg_send![&**voice, stopSpeakingAtBoundary: 0isize] };
            }
        });
    }
    pub(super) fn speaking() -> bool {
        VOICE.with(|voice| {
            voice
                .as_ref()
                // SAFETY: a BOOL property.
                .is_some_and(|voice| unsafe { msg_send![&**voice, isSpeaking] })
        })
    }
    /// What Edit ▸ Start Dictation does.
    pub(super) fn dictate() {
        let Some(app) = AnyClass::get(c"NSApplication") else {
            return;
        };
        if objc2::MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: AppKit on the checked main thread; no target sends it down the responder chain.
        unsafe {
            let app: *mut AnyObject = msg_send![app, sharedApplication];
            let nobody: *mut AnyObject = std::ptr::null_mut();
            let _: bool =
                msg_send![app, sendAction: sel!(startDictation:), to: nobody, from: nobody];
        }
    }
}

/// Encodes text as a NUL-terminated UTF-16 `LPCWSTR` for Win32 SAPI `ISpVoice::Speak`,
/// stripping embedded NULs so speech is never truncated early.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn encode_sapi_utf16(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(target_os = "windows")]
#[cfg_attr(test, allow(dead_code))]
mod win {
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
        sync::{
            OnceLock,
            atomic::{AtomicBool, Ordering},
            mpsc::{self, RecvTimeoutError, Sender},
        },
        time::Duration,
    };
    use windows_sys::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Input::KeyboardAndMouse::{
                INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_H,
                VK_LWIN,
            },
        },
        core::GUID,
    };

    // Standard SAPI 5.1 CLSID/IID and SPEAKFLAGS/SPRUNSTATE constants (verified against sapi51.h).
    const CLSID_SP_VOICE: GUID = GUID::from_u128(0x96749377_3391_11d2_9ee3_00c04f797396);
    const IID_ISP_VOICE: GUID = GUID::from_u128(0x6c44df74_72b9_4992_a1ec_ef996e0422d4);
    const SPF_ASYNC: u32 = 1;
    const SPF_PURGEBEFORESPEAK: u32 = 2;
    const SPF_IS_NOT_XML: u32 = 0x10;
    const SPRS_DONE: u32 = 1;
    const SPRS_IS_SPEAKING: u32 = 2;

    /// `SPVOICESTATUS` from `sapi51.h`.
    #[repr(C)]
    #[derive(Default)]
    struct SpVoiceStatus {
        ul_current_stream: u32,
        ul_last_stream_queued: u32,
        hr_last_result: i32,
        dw_running_state: u32,
        ul_input_word_pos: u32,
        ul_input_word_len: u32,
        ul_input_sent_pos: u32,
        ul_input_sent_len: u32,
        l_bookmark_id: i32,
        phoneme_id: u16,
        viseme_id: i32,
        dw_reserved1: u32,
        dw_reserved2: u32,
    }

    /// `ISpVoiceVtbl` prefix from `sapi51.h`:
    /// `IUnknown` [0..3], `ISpNotifySource` [3..10], `ISpEventSource` [10..13], `ISpVoice` [13..].
    #[repr(C)]
    struct SpVoiceVtbl {
        _query_interface: *const c_void,
        _add_ref: *const c_void,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        _notify_source: [*const c_void; 7],
        _event_source: [*const c_void; 3],
        _voice_before_speak: [*const c_void; 7],
        speak: unsafe extern "system" fn(*mut c_void, *const u16, u32, *mut u32) -> i32,
        _speak_stream: *const c_void,
        get_status:
            unsafe extern "system" fn(*mut c_void, *mut SpVoiceStatus, *mut *mut u16) -> i32,
    }

    const _: () = {
        let slot = size_of::<*const c_void>();
        assert!(std::mem::offset_of!(SpVoiceVtbl, release) == 2 * slot);
        assert!(std::mem::offset_of!(SpVoiceVtbl, speak) == 20 * slot);
        assert!(std::mem::offset_of!(SpVoiceVtbl, get_status) == 22 * slot);
        assert!(size_of::<SpVoiceStatus>() == 52);
    };

    #[repr(C)]
    struct SpVoiceObject {
        vtable: *const SpVoiceVtbl,
    }

    struct ComApartment(bool);
    impl ComApartment {
        fn init_sta() -> Self {
            // SAFETY: initializes COM STA for this dedicated voice thread.
            let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
            Self(hr >= 0)
        }
    }
    impl Drop for ComApartment {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: matches a successful CoInitializeEx on this same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    struct SpVoice(std::ptr::NonNull<SpVoiceObject>);
    impl SpVoice {
        fn create() -> Option<Self> {
            let mut raw: *mut c_void = null_mut();
            // SAFETY: COM is initialized on this STA thread; CLSID_SpVoice/IID_ISpVoice are exact.
            let hr = unsafe {
                CoCreateInstance(
                    &CLSID_SP_VOICE,
                    null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ISP_VOICE,
                    &mut raw,
                )
            };
            if hr >= 0 {
                std::ptr::NonNull::new(raw.cast()).map(Self)
            } else {
                None
            }
        }

        fn vtable(&self) -> &SpVoiceVtbl {
            // SAFETY: a successful CoCreateInstance gives us an owned ISpVoice
            // reference whose vtable stays live until Release in Drop.
            unsafe { &*self.0.as_ref().vtable }
        }

        fn speak_async(&self, utf16: &[u16]) -> bool {
            // SAFETY: valid ISpVoice pointer; utf16 is NUL-terminated; SPF_IS_NOT_XML treats text literally.
            let hr = unsafe {
                (self.vtable().speak)(
                    self.0.as_ptr().cast(),
                    utf16.as_ptr(),
                    SPF_ASYNC | SPF_PURGEBEFORESPEAK | SPF_IS_NOT_XML,
                    null_mut(),
                )
            };
            hr >= 0
        }

        fn purge(&self) {
            // SAFETY: valid ISpVoice pointer; NULL text with SPF_PURGEBEFORESPEAK stops playback.
            unsafe {
                (self.vtable().speak)(
                    self.0.as_ptr().cast(),
                    null(),
                    SPF_ASYNC | SPF_PURGEBEFORESPEAK,
                    null_mut(),
                );
            }
        }

        fn is_speaking(&self) -> bool {
            let mut status = SpVoiceStatus::default();
            // SAFETY: valid ISpVoice pointer; null bookmark out-ptr avoids CoTaskMem allocation.
            let hr = unsafe {
                (self.vtable().get_status)(self.0.as_ptr().cast(), &mut status, null_mut())
            };
            if hr < 0 || status.hr_last_result < 0 {
                return false;
            }
            status.dw_running_state == SPRS_IS_SPEAKING
                || (status.dw_running_state != SPRS_DONE && status.ul_last_stream_queued > 0)
        }
    }
    impl Drop for SpVoice {
        fn drop(&mut self) {
            // SAFETY: releases the COM reference acquired from CoCreateInstance on this STA thread.
            unsafe {
                (self.vtable().release)(self.0.as_ptr().cast());
            }
        }
    }

    enum VoiceCmd {
        Speak(Vec<u16>),
        Stop,
    }

    static SPEAKING: AtomicBool = AtomicBool::new(false);
    static WORKER: OnceLock<Sender<VoiceCmd>> = OnceLock::new();

    fn worker() -> &'static Sender<VoiceCmd> {
        WORKER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<VoiceCmd>();
            let _ = std::thread::Builder::new()
                .name("sapi-tts".into())
                .spawn(move || {
                    let _com = ComApartment::init_sta();
                    let Some(voice) = SpVoice::create() else {
                        SPEAKING.store(false, Ordering::Release);
                        return;
                    };
                    loop {
                        let cmd = if SPEAKING.load(Ordering::Acquire) {
                            match rx.recv_timeout(Duration::from_millis(80)) {
                                Ok(cmd) => cmd,
                                Err(RecvTimeoutError::Timeout) => {
                                    SPEAKING.store(voice.is_speaking(), Ordering::Release);
                                    continue;
                                }
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                        } else {
                            match rx.recv() {
                                Ok(cmd) => cmd,
                                Err(_) => break,
                            }
                        };
                        let mut latest = cmd;
                        while let Ok(newer) = rx.try_recv() {
                            latest = newer;
                        }
                        match latest {
                            VoiceCmd::Speak(utf16) => {
                                let ok = voice.speak_async(&utf16);
                                SPEAKING.store(ok, Ordering::Release);
                            }
                            VoiceCmd::Stop => {
                                voice.purge();
                                SPEAKING.store(false, Ordering::Release);
                            }
                        }
                    }
                });
            tx
        })
    }

    pub(super) fn speak(text: &str) {
        let utf16 = super::encode_sapi_utf16(text);
        if utf16.len() <= 1 {
            stop();
            return;
        }
        SPEAKING.store(true, Ordering::Release);
        if worker().send(VoiceCmd::Speak(utf16)).is_err() {
            SPEAKING.store(false, Ordering::Release);
        }
    }
    pub(super) fn stop() {
        SPEAKING.store(false, Ordering::Release);
        if let Some(tx) = WORKER.get() {
            let _ = tx.send(VoiceCmd::Stop);
        }
    }
    pub(super) fn speaking() -> bool {
        SPEAKING.load(Ordering::Acquire)
    }
    /// Win+H opens Windows' voice typing.
    pub(super) fn dictate() {
        let key = |key, flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let keys = [
            key(VK_LWIN, 0),
            key(VK_H, 0),
            key(VK_H, KEYEVENTF_KEYUP),
            key(VK_LWIN, KEYEVENTF_KEYUP),
        ];
        // SAFETY: four whole INPUTs and the size of one.
        unsafe {
            SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32);
        }
    }
}

/// Tests hear nothing; they read back what would have been said.
#[cfg(test)]
mod quiet {
    use std::cell::{Cell, RefCell};

    thread_local! {
        pub(super) static SAID: RefCell<Option<String>> = const { RefCell::new(None) };
        pub(super) static LISTENING: Cell<bool> = const { Cell::new(false) };
    }
    pub(super) fn speak(text: &str) {
        SAID.set(Some(text.to_owned()));
    }
    pub(super) fn stop() {
        SAID.set(None);
    }
    pub(super) fn speaking() -> bool {
        SAID.with_borrow(Option::is_some)
    }
    pub(super) fn dictate() {
        LISTENING.set(true);
    }
}
/// What a test's `read` would have said, and whether its `listen` was asked for.
#[cfg(test)]
pub(crate) fn heard() -> (Option<String>, bool) {
    (
        quiet::SAID.with_borrow(Clone::clone),
        quiet::LISTENING.get(),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn only_the_words_are_read() {
        let text = "## 结果\n**修好了** `main.rs`：\n```rust\nfn main() {}\n```\n> 已推送 ~~草稿~~";
        assert_eq!(words(text), "结果\n修好了 main.rs：\n已推送 草稿");
        assert_eq!(words("```\nlet x = 1;\n```"), "");
        // What only looks like a mark is part of the words.
        let literal = "Use C# rather than C.\n\n- `user_id` is 2 * 3 > 5";
        assert_eq!(
            words(literal),
            "Use C# rather than C.\nuser_id is 2 * 3 > 5"
        );
    }

    #[test]
    fn sapi_utf16_handles_empty_nuls_cjk_emoji_and_ssml_tags() {
        assert_eq!(encode_sapi_utf16(""), vec![0]);
        assert_eq!(encode_sapi_utf16("\0\0\0"), vec![0]);
        let sample = "你好\0<voice name=\"x\">猫🐱</voice>\0";
        let encoded = encode_sapi_utf16(sample);
        assert_eq!(encoded.last(), Some(&0));
        assert!(!encoded[..encoded.len() - 1].contains(&0));
        assert_eq!(
            String::from_utf16(&encoded[..encoded.len() - 1]).unwrap(),
            "你好<voice name=\"x\">猫🐱</voice>"
        );
    }

    proptest! {
        #[test]
        fn sapi_utf16_encoding_strips_embedded_nuls_and_terminates_cleanly(
            chars in prop::collection::vec(
                prop_oneof![
                    any::<char>(),
                    Just('\0'),
                    prop::sample::select(vec!['猫', '中', '😀', '🐱', '<', '>', '/', '&']),
                ],
                0..96,
            )
        ) {
            let input: String = chars.into_iter().collect();
            let encoded = encode_sapi_utf16(&input);
            prop_assert!(!encoded.is_empty());
            prop_assert_eq!(encoded.last(), Some(&0));
            let body = &encoded[..encoded.len() - 1];
            prop_assert!(!body.contains(&0));
            let decoded = String::from_utf16(body).expect("valid UTF-16");
            prop_assert_eq!(decoded, input.replace('\0', ""));
        }
    }

    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }

    /// If `source[i..]` starts a Rust string, raw string, or char literal, return the byte index
    /// immediately past its closing delimiter. Lifetimes (`'a`) and raw identifiers (`r#type`)
    /// return `None`.
    fn skip_string_or_char(source: &str, i: usize) -> Option<usize> {
        let bytes = source.as_bytes();
        if bytes[i] == b'r' {
            let valid_prefix = i == 0
                || !is_ident_byte(bytes[i - 1])
                || (matches!(bytes[i - 1], b'b' | b'c')
                    && (i == 1 || !is_ident_byte(bytes[i - 2])));
            if valid_prefix {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b'#' {
                    j += 1;
                }
                let hashes = j - (i + 1);
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    while j < bytes.len() {
                        if bytes[j] == b'"'
                            && j + 1 + hashes <= bytes.len()
                            && bytes[j + 1..j + 1 + hashes].iter().all(|&b| b == b'#')
                        {
                            return Some(j + 1 + hashes);
                        }
                        j += 1;
                    }
                    return Some(bytes.len());
                }
            }
            return None;
        }
        if bytes[i] == b'"' {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(bytes.len());
                } else if bytes[j] == b'"' {
                    return Some(j + 1);
                } else {
                    j += 1;
                }
            }
            return Some(bytes.len());
        }
        if bytes[i] == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                let mut j = i + 2;
                if j < bytes.len() {
                    j += 1;
                }
                while j < bytes.len() {
                    if bytes[j] == b'\'' {
                        return Some(j + 1);
                    }
                    if bytes[j] == b'\n' {
                        break;
                    }
                    j += 1;
                }
            } else if i + 1 < bytes.len()
                && bytes[i + 1] != b'\''
                && bytes[i + 1] != b'\n'
                && let Some(ch) = source[i + 1..].chars().next()
            {
                let close = i + 1 + ch.len_utf8();
                if close < bytes.len() && bytes[close] == b'\'' {
                    return Some(close + 1);
                }
            }
        }
        None
    }

    /// Strip `//` and `/* ... */` comments (while preserving string, raw string, and char
    /// literals) so explanatory comments never trip source bans.
    pub(crate) fn strip_rust_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        let mut block_depth = 0usize;
        while i < bytes.len() {
            if block_depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    block_depth += 1;
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    block_depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
            if let Some(end) = skip_string_or_char(source, i) {
                out.push_str(&source[i..end]);
                i = end;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                block_depth = 1;
                i += 2;
                continue;
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    /// Advance past the single item, statement, block, field, or variant annotated by
    /// `#[cfg(test)]`. Expects comments to already be stripped from `source`.
    fn skip_cfg_test_item(source: &str, mut i: usize) -> usize {
        let bytes = source.as_bytes();
        loop {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'#' && bytes[i + 1] == b'[' {
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if let Some(end) = skip_string_or_char(source, i) {
                        i = end;
                        continue;
                    }
                    match bytes[i] {
                        b'[' => {
                            depth += 1;
                            i += 1;
                        }
                        b']' => {
                            depth -= 1;
                            i += 1;
                        }
                        _ => {
                            let ch = source[i..].chars().next().unwrap();
                            i += ch.len_utf8();
                        }
                    }
                }
            } else {
                break;
            }
        }

        let mut peek = i;
        if source[peek..].starts_with("pub")
            && bytes.get(peek + 3).is_none_or(|&b| !is_ident_byte(b))
        {
            peek += 3;
            while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
                peek += 1;
            }
            if peek < bytes.len() && bytes[peek] == b'(' {
                let mut depth = 1usize;
                peek += 1;
                while peek < bytes.len() && depth > 0 {
                    match bytes[peek] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    peek += 1;
                }
                while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
                    peek += 1;
                }
            }
        }
        let word_end = source[peek..]
            .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .map_or(bytes.len(), |off| peek + off);
        let first_word = &source[peek..word_end];
        let is_item_or_block = bytes.get(peek) == Some(&b'{')
            || matches!(
                first_word,
                "mod"
                    | "fn"
                    | "async"
                    | "unsafe"
                    | "const"
                    | "static"
                    | "impl"
                    | "struct"
                    | "enum"
                    | "trait"
                    | "type"
                    | "use"
                    | "extern"
                    | "macro_rules"
            );

        let mut brace_depth = 0usize;
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut angle_depth = 0usize;
        while i < bytes.len() {
            if let Some(end) = skip_string_or_char(source, i) {
                i = end;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'=' && bytes[i + 1] == b'>' {
                angle_depth = 0;
                i += 2;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'>' {
                i += 2;
                continue;
            }
            match bytes[i] {
                b'{' => {
                    brace_depth += 1;
                    i += 1;
                }
                b'}' => {
                    if brace_depth == 0 {
                        return i;
                    }
                    brace_depth -= 1;
                    i += 1;
                    if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                        return i;
                    }
                }
                b'(' => {
                    paren_depth += 1;
                    i += 1;
                }
                b')' => {
                    paren_depth = paren_depth.saturating_sub(1);
                    i += 1;
                }
                b'[' => {
                    bracket_depth += 1;
                    i += 1;
                }
                b']' => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    i += 1;
                }
                b'<' if !is_item_or_block
                    && i > 0
                    && (is_ident_byte(bytes[i - 1]) || bytes[i - 1] == b':') =>
                {
                    angle_depth += 1;
                    i += 1;
                }
                b'>' if !is_item_or_block => {
                    angle_depth = angle_depth.saturating_sub(1);
                    i += 1;
                }
                b';' if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                    return i + 1;
                }
                b',' if !is_item_or_block
                    && brace_depth == 0
                    && paren_depth == 0
                    && bracket_depth == 0
                    && angle_depth == 0 =>
                {
                    return i + 1;
                }
                _ => {
                    let ch = source[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                }
            }
        }
        bytes.len()
    }

    /// Remove only the items/statements annotated with `#[cfg(test)]` without truncating
    /// production code that follows early test helpers. Expects comments to be stripped first.
    pub(crate) fn strip_cfg_test_items(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        while i < bytes.len() {
            if let Some(end) = skip_string_or_char(source, i) {
                out.push_str(&source[i..end]);
                i = end;
                continue;
            }
            if source[i..].starts_with("#[cfg(test)]") {
                i = skip_cfg_test_item(source, i + "#[cfg(test)]".len());
                continue;
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    #[test]
    fn windows_speech_uses_native_sapi_com_and_never_spawns_powershell() {
        // Verify scanner handles CRLF checkouts, comments, and early #[cfg(test)] items cleanly.
        let sample = "#[cfg(test)]\r\nuse quiet as system;\r\n\
            // powershell pwsh CreateProcessW ShellExecuteW\r\n\
            fn keep() { let _ = \"/*\"; let _ = r#\"//\"#; CoCreateInstance(); }\r\n\
            #[cfg(test)]\r\nmod tests { fn ignored() { let _ = \"powershell\"; } }\r\n";
        let sample_prod = strip_cfg_test_items(&strip_rust_comments(sample));
        assert!(sample_prod.contains("CoCreateInstance"));
        assert!(!sample_prod.contains("powershell"));
        assert!(!sample_prod.contains("ignored"));

        let source = include_str!("speech.rs");
        for variant in [
            source.to_owned(),
            source.replace("\r\n", "\n").replace('\n', "\r\n"),
        ] {
            let prod = strip_cfg_test_items(&strip_rust_comments(&variant));
            assert!(
                !prod.trim().is_empty() && prod.len() > source.len() / 4,
                "scanner must retain non-empty production code"
            );
            let lower = prod.to_ascii_lowercase();
            assert!(
                !lower.contains("powershell") && !lower.contains("pwsh"),
                "Windows speech must not shell out to PowerShell"
            );
            for forbidden in [
                "Command::new",
                "std::process::Command",
                "process::Command",
                "CreateProcessW",
                "ShellExecuteW",
            ] {
                assert!(
                    !prod.contains(forbidden),
                    "Windows speech must not spawn subprocesses ({forbidden})"
                );
            }
            assert!(prod.contains("CoCreateInstance"));
            assert!(prod.contains("CLSCTX_INPROC_SERVER"));
            assert!(prod.contains("CLSID_SP_VOICE"));
            assert!(prod.contains("IID_ISP_VOICE"));
            assert!(prod.contains("SPF_IS_NOT_XML"));
            assert!(prod.contains("hr_last_result"));
        }
    }

    /// objc2 checks each message against the class in a debug build, so a wrong selector or type
    /// fails here. Nothing is said: there are no words.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_voice_takes_every_message() {
        mac::voice_for("こんにちは、世界。");
        assert!(mac::voice_for("OK").is_none());
        mac::speak("");
        mac::speaking();
        mac::stop();
        assert!(!mac::speaking());
    }
}
