use super::protocol::{Call, Request};
use super::providers;
use super::state::{
    BotStage, ModelPage, NAMES, Onboarding, PRIVACY_URL, Phase, TERMS_URL, auth_url, color,
    connected_cli, random_index, valid_code, valid_email,
};
use crate::model::State;
use crate::theme::FocusHalo as _;
use crate::theme::tr;
use crate::view::checkbox::Checkbox;
use crate::view::field::ask_for;
use crate::view::quota::PHONE;
use crate::view::steps;
use rune::{Color, El, TextEdit, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::{Value, json};

pub fn consent_checkbox(
    k: &Kit,
    key: &str,
    accepted: bool,
    hide_label: bool,
    on_toggle: impl Fn(&mut State) + 'static,
) -> El {
    let mut box_el = Checkbox::new(accepted)
        .label(tr("我同意使用条款和隐私政策"))
        .on_toggle(on_toggle);
    if hide_label {
        box_el = box_el.hide_label();
    }
    box_el.build(k).key(key)
}

/// Expandable policy disclosures shared by GenmuID onboarding and account sign-in.
pub fn policy_disclosures<'a>(
    k: &Kit,
    prefix: &'static str,
    policies: impl IntoIterator<Item = (&'a str, &'a str)>,
    is_open: impl Fn(usize, &str) -> bool,
    on_toggle: impl Fn(&mut State, usize, String) + Copy + 'static,
) -> Vec<El> {
    let mut out = Vec::new();
    for (index, (title, body)) in policies.into_iter().enumerate() {
        let key = format!("{prefix}-{index}");
        let open = is_open(index, &key);
        let toggle_key = key.clone();
        out.push(
            crate::view::quiet_disclosure(k, key, title.to_owned(), open)
                .on_press(move |s: &mut State| on_toggle(s, index, toggle_key.clone())),
        );
        if open {
            out.push(
                text(body.to_owned())
                    .font(crate::theme::font(k, 12.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .selectable(true),
            );
        }
    }
    out
}

/// A bundled picture, kept alive in the artwork cache: the image cache holds handles weakly,
/// so one rebuilt every frame decodes again and blinks out for that frame.
pub(super) fn picture(s: &State, key: &str, bytes: &'static [u8], size: f32) -> El {
    let picture = el().size(size, size).a11y_hidden();
    let Some(cache) = &s.images else {
        return picture;
    };
    let mut kept = s.artwork.borrow_mut();
    let pixels = kept
        .entry(key.into())
        .or_insert_with(|| cache.load(bytes))
        .pixels();
    picture.pixels_fit(pixels, rune::SurfaceFit::Fit)
}

/// A phone's notch, home indicator and keyboard, in points: top, right, bottom, left.
pub(super) fn safe_area() -> [f32; 4] {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    return crate::hooks::default_hooks().mobile().insets();
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    [0.0; 4]
}

impl Onboarding {
    pub(crate) fn setup_index(&self) -> Option<u8> {
        if self.quiet {
            return None;
        }
        match self.phase {
            Phase::Servers => Some(1),
            Phase::Models => Some(2),
            Phase::Look => Some(3),
            Phase::Bot => Some(4),
            _ => None,
        }
    }

    pub(super) fn setup_steps(&self) -> Vec<Phase> {
        let mut path = Vec::with_capacity(5);
        if !self.local_only {
            path.push(Phase::Login);
        }
        if self.phase == Phase::Servers || self.showed_servers && !self.local_only {
            path.push(Phase::Servers);
        }
        let joining = self.phase == Phase::Servers && self.primary.is_some() && !self.local_setup;
        if !joining {
            path.extend([Phase::Models, Phase::Look, Phase::Bot]);
        }
        path
    }

    pub(super) fn step_avatar(&self) -> Value {
        if self.phase == Phase::Bot {
            self.look.preview("🤖")
        } else {
            crate::view::bot_avatar::Look::from_bot(&self.main).preview("🤖")
        }
    }
}

pub(super) fn setup_counter(k: &Kit, path: &[Phase], done: usize) -> El {
    use crate::view::{icons, panels::icons as panel};
    // The active marker and the last completed step share the line with the title.
    let shown = match path.get(done) {
        Some(Phase::Look | Phase::Bot) => done.saturating_sub(1)..done + 1,
        Some(_) => done..done + 1,
        None => 0..path.len(),
    };
    let slots = shown.map(|i| {
        let phase = &path[i];
        let (id, glyph) = match phase {
            Phase::Servers => ("server", &panel::SERVER),
            Phase::Models => ("models", &panel::BOXES),
            Phase::Look => ("look", &panel::PALETTE),
            Phase::Bot => ("bot", &panel::BOT),
            _ => ("login", &icons::USER),
        };
        // The active dot becomes the completed icon within the same progress strip.
        if i == done {
            steps::dot(k, true)
                .key(format!("setup-{id}-active"))
                .matched(format!("setup-{id}"))
        } else {
            steps::token(
                k,
                (i + 1 == done).then(|| format!("setup-{id}")),
                glyph,
                true,
                true,
            )
        }
    });
    steps::counter(k, done, path.len(), slots)
        .key("setup-progress")
        .role("progressbar")
        .range_value(done as f64, 0.0, path.len() as f64)
        .label(format!("{done}/{}", path.len()))
}

fn header(s: &State, k: &Kit, heading: &str, width: f32) -> El {
    let o = &s.onboarding;
    let path = o.setup_steps();
    let done = path.iter().position(|phase| *phase == o.phase).unwrap_or(0);
    let editable = o.phase == Phase::Bot && o.stage == BotStage::Details;
    let mut avatar = o.step_avatar();
    if editable {
        avatar["name"] = json!(o.bot_name.text);
    }
    let face = crate::art::picker_avatar(s, &avatar, 36.0, k.dark, false);
    let face = if editable {
        let button = el()
            .key("onboarding-avatar")
            .role("button")
            .label(tr("换个头像"))
            .size(48.0, 48.0)
            .center()
            .radius(crate::theme::radius::PILL)
            .focusable(!o.busy)
            .disabled(o.busy)
            .focus_halo(k, crate::theme::radius::PILL)
            .press_on_return()
            .on_press(|s: &mut State| s.onboarding.look.begin_edit())
            .child(face);
        if o.busy {
            button
        } else {
            button.hover(crate::theme::hover_fill(k))
        }
    } else {
        face.opacity(0.55 + 0.45 * done as f32 / path.len() as f32)
    };
    let mut heading = form_title(o, k, heading, width);
    if o.phase == Phase::Bot && !editable {
        heading = el()
            .key("onboarding-hello")
            .focusable(o.stage == BotStage::Hello)
            .focus_ring(1.5, 1.0, k.c.border_focus)
            .on_press(|s: &mut State| s.onboarding.stage = BotStage::Look)
            .child(heading);
    }
    row()
        .key("setup-header")
        .w_full()
        .gap(12.0)
        .center_y()
        .child(steps::face(k, face, 48.0, done, path.len()).key("setup-avatar"))
        .child(heading.grow(1.0).min_w(0.0))
        .child(setup_counter(k, &path, done))
}

pub(crate) fn completion(s: &State, k: &Kit) -> Option<El> {
    let result = s.onboarding.completed.as_ref()?;
    let done = result.progress.len();
    let avatar = crate::art::picker_avatar(s, &result.avatar, 32.0, k.dark, true);
    Some(
        row()
            .key("setup-completed")
            .role("status")
            .label(tr("已完成"))
            .gap(12.0)
            .center_y()
            .py(8.0)
            .px(14.0)
            .radius(crate::theme::radius::PILL)
            .fill(k.c.bg_base)
            .border(1.0, crate::theme::separator(k))
            .child(steps::face(k, avatar, 42.0, done, done))
            .child(setup_counter(k, &result.progress, done)),
    )
}

fn form_title(o: &Onboarding, k: &Kit, heading: &str, width: f32) -> El {
    // Avatar, gaps, progress slots and count stay fixed as the title adapts.
    let slots = if matches!(o.phase, Phase::Look | Phase::Bot) {
        49.0
    } else {
        26.0
    };
    let room = width - 48.0 - 24.0 - slots - crate::theme::line(k, 24.0);
    let measure = |s: &str| {
        rune::text::measure(s, &[], crate::theme::font(k, 20.0, 600.0), None)
            .0
            .ceil()
    };
    let mut visible = heading.to_owned();
    let mut size = measure(heading);
    if size > room {
        let short = match o.phase {
            Phase::Servers if !o.workbenches() => "服务器",
            Phase::Models => match o.model_page {
                ModelPage::Choices => "模型",
                ModelPage::Free => "免费",
                ModelPage::Subscription => "订阅",
                ModelPage::Api => "API Key",
            },
            Phase::Bot => "主 Bot",
            _ => heading,
        };
        visible = tr(short);
        size = measure(&visible);
    }
    let mut label = text(visible)
        .font(crate::theme::font(k, 20.0, 600.0).lh(crate::theme::line(k, 26.0)))
        .color(k.c.text_base)
        .role("heading");
    if size > room {
        label = label.font(crate::theme::font(
            k,
            (20.0 * room / size).floor().max(12.0),
            600.0,
        ));
    }
    label
        .key("setup-form-title")
        .max_lines(1)
        .label(heading.to_owned())
}

/// The ring round the account's mark while the browser has the owner, and the disc inside it.
pub(super) const WAIT_RING: f32 = 64.0;
pub(super) const WAIT_DISC: f32 = 48.0;

pub(super) fn label(k: &Kit, value: &str) -> El {
    text(value.to_owned())
        .font(crate::theme::font(k, 13.0, 400.0).lh(20.0))
        .color(k.c.text_muted)
        .wrap_anywhere()
}

pub(super) const CARD_MARGIN: f32 = 16.0;
pub(super) const CARD_PADDING: f32 = 28.0;
const COMPACT_PADDING: f32 = 12.0;
pub(super) const INPUT_INSET: f32 = 12.0;

/// The app's own field at the first run's 48pt. `state` is how it stands: see
/// [`crate::view::field::state`].
pub(super) fn input(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    value: &TextEdit,
    edit: fn(&mut Onboarding) -> &mut TextEdit,
    // Enter does what the step's main button does, while that button can be pressed.
    submit: Option<fn(&mut State)>,
) -> El {
    input_with(
        s,
        k,
        key,
        label,
        value,
        edit,
        std::convert::identity,
        submit,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn input_with(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    value: &TextEdit,
    edit: fn(&mut Onboarding) -> &mut TextEdit,
    configure: impl FnOnce(TextInput) -> TextInput,
    submit: Option<fn(&mut State)>,
) -> El {
    let field = TextInput::new(value)
        .label(label)
        .placeholder(label)
        .width(None)
        .height(46.0)
        .text_style(crate::theme::font(k, 15.0, 400.0).lh(crate::theme::line(k, 22.0)))
        .on_edit(move |s: &mut State| edit(&mut s.onboarding))
        .on_submit(move |s: &mut State, _| {
            if let Some(submit) = submit {
                submit(s);
            }
        })
        .plain();
    let state = crate::view::field::state(s, key, value);
    let well = el().key(key).w_full().h(48.0).center_y();
    let well = crate::theme::well_state(k, well, state).pl(INPUT_INSET);
    let well = if k.is_increased_contrast() {
        well.border(
            1.0,
            crate::theme::control_line(k, k.c.text_base.alpha(0.16)),
        )
    } else {
        well
    };
    well.child(configure(field).build(k).w_full())
}

/// Keep the address recognizable on narrow screens without changing the delivery target.
pub(super) fn code_hint(recipient: &str, style: rune::TextStyle, width: f32) -> String {
    use genmubot_client_core::i18n::t;
    let prefix = t("验证码已发送到 {0}", &[""]);
    let remaining = width - rune::text::measure(&prefix, &[], style, None).0;
    let fit = rune::text::fit_middle(recipient, style, remaining, &rune::MiddleTruncate::DEFAULT);
    t("验证码已发送到 {0}", &[&fit.format(recipient, "…")])
}

pub(super) fn styled_button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    variant: ButtonVariant,
    press: impl Fn(&mut State) + 'static,
) -> El {
    crate::theme::Button::new(label)
        .variant(variant)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .on_press(press)
        .build(k)
        .key(key)
}

/// The main keys of the first run's forms: each goes to the field it still waits for.
fn sign_in(s: &mut State) {
    if valid_email(&s.onboarding.email.text) {
        s.onboarding.submit_email();
    } else {
        ask_for(s, "onboarding-email", |s| &mut s.onboarding.email);
    }
}

fn verify(s: &mut State) {
    if valid_code(s.onboarding.code.text.trim()) {
        s.onboarding.verify();
    } else {
        ask_for(s, "onboarding-code", |s| &mut s.onboarding.code);
    }
}

fn submit_cli_code(s: &mut State) {
    if providers::valid_code(&s.onboarding.cli_code.text) {
        s.onboarding.submit_cli_code();
    } else {
        ask_for(s, "onboarding-cli-code", |s| &mut s.onboarding.cli_code);
    }
}

fn team_submit(s: &mut State) {
    let hooks = crate::hooks::default_hooks();
    let f = &s.onboarding.team;
    let company = f.company.text.trim();
    let named = f.names(hooks.as_ref()).is_some();
    let wrong_company = hooks
        .session()
        .team_login()
        .is_some_and(|t| t.company_invalid(company));
    if !named && (company.is_empty() || wrong_company) {
        ask_for(s, "onboarding-team-company", |s| {
            &mut s.onboarding.team.company
        });
    } else if !named {
        ask_for(s, "onboarding-team-user", |s| &mut s.onboarding.team.user);
    } else if f.secret().is_none() {
        ask_for(s, "onboarding-team-password", |s| {
            &mut s.onboarding.team.password
        });
    } else {
        s.onboarding.team_submit();
    }
}

/// `input`'s Enter: the step's main action, only while its button could be pressed.
pub(super) fn when(ready: bool, submit: fn(&mut State)) -> Option<fn(&mut State)> {
    ready.then_some(submit)
}

pub(super) fn sub_heading(k: &Kit, value: impl rune::el::IntoTextStr) -> El {
    text(value)
        .font(crate::theme::font(k, 16.0, 600.0).lh(22.0))
        .color(k.c.text_base)
        .role("heading")
}

/// The step's main action: the app's own Submit key, full width.
pub(super) fn primary(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    styled_button(k, key, label, disabled, ButtonVariant::Submit, press)
        .w_full()
        .h(48.0)
        .radius(crate::theme::radius::PILL)
}

pub(super) fn pill_button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    styled_button(k, key, label, disabled, ButtonVariant::Neutral, press)
        .w_full()
        .h(48.0)
        .radius(crate::theme::radius::PILL)
}

/// "Hello" in each of [`LANGUAGES`](genmubot_client_core::i18n::LANGUAGES), said by the page
/// in the language picked.
pub(super) fn hello(code: &str) -> &'static str {
    match code {
        "id" => "Halo",
        "de" | "nl" => "Hallo",
        "es" => "Hola",
        "fr" => "Bonjour",
        "it" => "Ciao",
        "pl" => "Cześć",
        "pt" => "Olá",
        "tr" => "Merhaba",
        "ru" => "Привет",
        "ja" => "こんにちは",
        "zh" | "zh-Hant" => "你好",
        "ko" => "안녕하세요",
        _ => "Hello",
    }
}

/// The first run's first card: every language by its own name. A pick switches the page at
/// once, so it greets and reads in the language chosen before Continue leads to sign-in.
pub(super) const LANGUAGE_SELECT: &str = "onboarding-language";

/// A greeting, the language, then Continue.
/// The open list goes into `layer`, over the page.
pub(super) fn language_card(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    use genmubot_client_core::i18n::{LANGUAGES, current};
    let now = current();
    let names: Vec<String> = LANGUAGES
        .iter()
        .map(|(_, name)| (*name).to_owned())
        .collect();
    let current_idx = LANGUAGES.iter().position(|(code, _)| *code == now);
    let shown = current_idx.map_or("", |i| LANGUAGES[i].1);
    let open = crate::view::select_open(s, LANGUAGE_SELECT);
    if open {
        let min_width = rune::memo::layout("onboarding-language-trigger")
            .map_or(280.0, |[_, _, width, _]| width);
        layer.extend(crate::view::select_menu(
            s,
            k,
            LANGUAGE_SELECT,
            &tr("选择你的语言"),
            &names,
            current_idx,
            min_width,
            |s, index, _| {
                if let Some((code, _)) = LANGUAGES.get(index) {
                    s.dispatch(crate::model::Action::SetLanguage((*code).to_owned()));
                }
            },
        ));
    }
    let field = row()
        .key("onboarding-language-trigger")
        .role("combobox")
        .label(tr("选择你的语言"))
        .a11y_value(shown)
        .expanded(open)
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        // Open, it keeps its hover fill: the list takes the pointer the moment it is pressed.
        .fill(if open {
            crate::theme::hover_fill(k)
        } else {
            Color::TRANSPARENT
        })
        .hover(crate::theme::hover_fill(k))
        .child(icon(&crate::view::icons::GLOBE, 16.0).color(k.c.icon_base))
        .child(
            text(shown)
                .font(crate::theme::font(k, 15.0, 500.0))
                .color(k.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .max_lines(1),
        )
        .child(
            icon(
                if open {
                    k.glyph.chevron_up
                } else {
                    k.glyph.chevron_down
                },
                16.0,
            )
            .color(k.c.icon_base),
        )
        .on_press(|s: &mut State| crate::view::toggle_select(s, LANGUAGE_SELECT));
    col()
        .w_full()
        .gap(16.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .center()
                .pb(8.0)
                .child(
                    // Keyed by language, so each pick says hello anew.
                    text(hello(now))
                        .key(format!("onboarding-hello-{now}"))
                        .font(crate::theme::font(k, 32.0, 700.0))
                        .color(k.c.text_base)
                        .role("heading")
                        .transition(
                            rune::Transition::offset(0.0, 8.0)
                                .combined(rune::Transition::opacity()),
                        ),
                )
                .child(
                    text(tr("选择你的语言"))
                        .font(crate::theme::font(k, 14.0, 400.0))
                        .color(k.c.text_muted),
                ),
        )
        .child(crate::theme::card(k).child(field))
        .child(primary(
            k,
            "onboarding-language-continue",
            &tr("继续"),
            false,
            move |s| {
                // Accepting the displayed system language never fires a menu selection.
                s.language = now.into();
                s.onboarding.language_chosen();
            },
        ))
}

/// "GENMU ID" as the Account Centre signs its card: heavy type, an aurora highlighter
/// under "ID", the letters rising in one after another (AuthSignature.tsx).
pub(super) fn wordmark(k: &Kit) -> El {
    let style = crate::theme::font(k, 44.0, 900.0).lh(48.0).tracking(-2.0);
    let letter = |index: usize, value: &str| {
        text(value.to_owned())
            .font(style)
            .color(k.c.text_base)
            .transition(rune::Transition::offset(0.0, 10.0).combined(rune::Transition::opacity()))
            .enter_delay(index as f32 * 0.04)
    };
    // The highlighter is the "ID" box's own background, so it always sits under the letters.
    let band = color("#b5a5ef").alpha(0.8);
    let clear = band.alpha(0.0);
    let id = letter(5, "ID")
        .px(2.0)
        .radius(crate::theme::radius::XS)
        .linear_gradient(
            0.0,
            [
                (0.0, clear),
                (0.12, clear),
                (0.12, band),
                (0.46, band),
                (0.46, clear),
                (1.0, clear),
            ],
        );
    row()
        .w_full()
        .center()
        .pb(24.0)
        .role("heading")
        .label(tr("登录 GenmuID"))
        .children(
            "GENMU"
                .chars()
                .enumerate()
                .map(|(i, c)| letter(i, &c.to_string()).a11y_hidden()),
        )
        .child(id.ml(10.0).a11y_hidden())
}

pub(super) fn button(
    k: &Kit,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    styled_button(k, key, label, disabled, ButtonVariant::GhostMuted, press)
}

pub(super) fn external(k: &Kit, key: &str, title: &str, url: String) -> El {
    text(title.to_owned())
        .font(crate::theme::font(k, 12.0, 600.0))
        .color(k.c.text_base)
        .key(key)
        .role("link")
        .label(title)
        .focusable(true)
        .focus_ring(1.5, 1.0, k.c.border_focus)
        .on_press(move |s: &mut State| s.dispatch(crate::model::Action::OpenUrl(url.clone())))
}

pub(super) fn actions(children: impl IntoIterator<Item = El>) -> El {
    row()
        .w_full()
        .gap(4.0)
        .center()
        .flex_wrap()
        .children(children)
}

/// The "or" between the email form and the account buttons.
pub(super) fn or_line(k: &Kit) -> El {
    let line = || el().h(1.0).grow(1.0).fill(crate::theme::separator(k));
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(line())
        .child(label(k, &tr("或")))
        .child(line())
        .a11y_hidden()
}

pub(super) fn provider_button(
    s: &State,
    k: &Kit,
    provider: &'static str,
    name: &'static str,
    busy: bool,
) -> El {
    let title = genmubot_client_core::i18n::t("使用 {0} 继续", &[name]);
    way_in(
        k,
        &format!("onboarding-{provider}"),
        title,
        providers::logo(s, provider),
        name.to_owned(),
        busy,
        move |s| {
            let locale = genmubot_client_core::i18n::current().to_owned();
            if s.onboarding.terms {
                s.onboarding.browser_via = Some(provider);
                s.onboarding.call(Call::BrowserStart { provider, locale });
            } else {
                s.onboarding.error = Some(tr("请先同意用户协议和隐私政策。"));
            }
        },
    )
}

/// One of the other ways in, side by side under the email form: Account Centre `.auth-method`,
/// a white pill, the mark and the name, ink on white in both themes so the Google and Apple
/// marks keep their own colours.
fn way_in(
    k: &Kit,
    key: &str,
    title: String,
    mark: El,
    name: String,
    busy: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let ink = color("#17171c");
    crate::theme::Button::new(&title)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Large)
        .disabled(busy)
        .label_with(move |style, _| {
            row()
                .gap(8.0)
                .center()
                .child(mark)
                .child(text(name).font(style).color(ink).max_lines(1).truncate())
        })
        .on_press(press)
        .build(k)
        .key(key)
        .w(0.0)
        .grow(1.0)
        .h(48.0)
        .radius(crate::theme::radius::PILL)
        .fill(Color::WHITE)
        .border(1.0, crate::theme::control_line(k, ink.alpha(0.16)))
}

/// One consent checkbox beside the policy links; the privacy policy covers error reports, which
/// can be turned off in general settings.
pub(super) fn terms(k: &Kit, accepted: bool) -> El {
    let words = |value: &str| {
        text(value.to_owned())
            .font(crate::theme::font(k, 12.0, 400.0))
            .color(k.c.text_muted)
    };
    // Each language places the two links itself (Japanese puts both before the verb):
    // splitting at the braces leaves text at even places and the blank's number at odd ones.
    let link = |key, title: String, url: &str| external(k, key, &title, url.into());
    let line = tr("我同意{0}和{1}");
    let pieces = line.split(['{', '}']).enumerate().filter_map(|(i, piece)| {
        Some(match (i % 2, piece.trim()) {
            (0, "") => return None,
            (0, piece) => words(piece),
            (_, "0") => link("onboarding-terms-link", tr("用户协议"), TERMS_URL),
            _ => link("onboarding-privacy-link", tr("隐私政策"), PRIVACY_URL),
        })
    });
    row()
        .w_full()
        .min_h(32.0)
        .gaps(2.0, 4.0)
        .flex_wrap()
        .center()
        .child(consent_checkbox(
            k,
            "onboarding-terms",
            accepted,
            true,
            |s| s.onboarding.terms = !s.onboarding.terms,
        ))
        .children(pieces)
}

/// One place to work in: its mark, name and state, opened with a press.
pub(super) fn choice(
    k: &Kit,
    key: &str,
    mark: &'static rune::Icon,
    name: String,
    state: Option<(Color, String)>,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let trailing = state.map(|(color, label)| {
        let value = text(label.clone())
            .font(crate::theme::font(k, 12.0, 500.0))
            .color(color);
        (label, value)
    });
    choice_card(
        k,
        key,
        mark,
        name,
        ChoiceDetail {
            trailing,
            server: true,
            ..Default::default()
        },
        disabled,
        press,
    )
}

#[derive(Default)]
pub(super) struct ChoiceDetail {
    below: Option<String>,
    trailing: Option<(String, El)>,
    server: bool,
    compact: bool,
}

impl ChoiceDetail {
    pub(super) fn note(line: String) -> Self {
        Self {
            below: Some(line),
            server: true,
            ..Default::default()
        }
    }
}

fn mark_spacing(compact: bool) -> (f32, f32) {
    if compact { (16.0, 1.0) } else { (20.0, 3.0) }
}

const MODEL_TILE: f32 = 28.0;

fn model_card_width(k: &Kit, o: &Onboarding, compact: bool) -> f32 {
    let measure = |s: &str, size, weight| {
        rune::text::measure(&tr(s), &[], crate::theme::font(k, size, weight), None)
            .0
            .ceil()
    };
    let title = |name| measure(name, if compact { 14.0 } else { 15.0 }, 600.0);
    let row = |name, hint| title(name) + measure(hint, 12.0, 500.0);
    let count = o.subscriptions().count();
    let (size, gap) = mark_spacing(compact);
    let logos = count as f32 * size + count.saturating_sub(1) as f32 * gap;
    let content = row("使用免费模型", "无需 AI 订阅")
        .max(title("使用我的 AI 订阅") + logos)
        .max(row("使用 API Key", "无需安装 CLI"));
    // Outer padding, row insets, leading tile, three gaps and the disclosure arrow.
    let edges = if compact {
        2.0 * COMPACT_PADDING + 16.0 + 3.0 * 6.0
    } else {
        2.0 * CARD_PADDING + 24.0 + 3.0 * 12.0
    };
    edges + MODEL_TILE + 16.0 + content
}

fn model_hint(k: &Kit, line: String, compact: bool) -> ChoiceDetail {
    let value = text(line.clone())
        .font(crate::theme::font(k, 12.0, 500.0))
        .color(k.c.text_muted)
        .min_w(0.0)
        .max_lines(1)
        .truncate();
    ChoiceDetail {
        trailing: Some((line, value)),
        compact,
        ..Default::default()
    }
}

fn subscription_marks(k: &Kit, o: &Onboarding, compact: bool) -> ChoiceDetail {
    let mut names = Vec::new();
    let (size, gap) = mark_spacing(compact);
    let mut marks = row().gap(gap).center_y().a11y_hidden();
    for item in o.subscriptions() {
        let Some(id) = item["id"].as_str() else {
            continue;
        };
        names.push(item["name"].as_str().unwrap_or(id));
        let mark = crate::view::panels::providers::brands::tile(id, size, k);
        marks = marks.child(mark.key(format!("onboarding-mark-{id}")));
    }
    ChoiceDetail {
        trailing: (!names.is_empty()).then(|| (names.join(&tr("、")), marks)),
        compact,
        ..Default::default()
    }
}

/// The optional detail contributes its text to the button's accessible name.
pub(super) fn choice_card(
    k: &Kit,
    key: &str,
    mark: &'static rune::Icon,
    name: String,
    detail: ChoiceDetail,
    disabled: bool,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let ChoiceDetail {
        below,
        trailing,
        server,
        compact,
    } = detail;
    let label = trailing
        .as_ref()
        .map(|(line, _)| line)
        .or(below.as_ref())
        .map_or_else(|| name.clone(), |line| format!("{name}, {line}"));
    let (ink, muted, glyph) = (k.c.text_base, k.c.text_muted, k.c.icon_base);
    let wash = k.c.bg_accent.alpha(0.16);
    let title = crate::theme::font(k, if compact { 14.0 } else { 15.0 }, 600.0);
    let note = crate::theme::font(k, 12.0, 500.0);
    let tile = if server { 36.0 } else { MODEL_TILE };
    let choice = crate::theme::Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Large)
        .disabled(disabled)
        .label_with(move |_, _| {
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(if compact { 6.0 } else { 12.0 })
                .center_y()
                .child(
                    el().size(tile, tile)
                        .radius(crate::theme::radius::MD)
                        .fill(wash)
                        .center()
                        .child(icon(mark, if compact { 16.0 } else { 20.0 }).color(glyph))
                        .a11y_hidden(),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(name)
                                .font(title)
                                .color(ink)
                                .min_w(0.0)
                                .max_lines(1)
                                .truncate(),
                        )
                        .children(below.map(|line| {
                            text(line).font(note).color(muted).max_lines(2).min_w(0.0)
                        })),
                )
                .children(trailing.map(|(_, element)| element))
                .child(
                    icon(&crate::view::icons::CHEVRON_RIGHT, 16.0)
                        .color(glyph)
                        .a11y_hidden(),
                )
        })
        .on_press(press)
        .build_with_corner(k, crate::theme::radius::MD)
        .key(key)
        .w_full()
        .px(if compact { 8.0 } else { 12.0 })
        .py(6.0);
    // Model choices use the standard row. Server rows can include a two-line note.
    if server { choice.min_h(60.0) } else { choice }
}

fn vendor_form(s: &State, k: &Kit, width: f32, busy: bool, layer: &mut Vec<El>) -> El {
    use crate::theme;
    use crate::view;
    use crate::view::field::{field, field_error, state};

    const SELECT: &str = "onboarding-vendor";
    let o = &s.onboarding;
    let active = o.selected_preset();
    let active_id = o.vendor_preset.as_deref().unwrap_or("custom");
    let name = active.map_or_else(
        || tr("自定义供应商"),
        |p| p["name"].as_str().unwrap_or(active_id).to_owned(),
    );
    let label = tr("模型供应商");
    let custom_allowed = crate::capabilities::node_custom_vendors(s);
    let mark = |id: &str| {
        if id == "custom" {
            let glyph = icon(&view::icons::GLOBE, theme::mark_tile_glyph(22.0));
            theme::mark_tile(k, 22.0, glyph.color(k.c.icon_base))
        } else {
            view::panels::providers::brands::tile(id, 22.0, k)
        }
    };
    let open = !busy && view::select_open(s, SELECT);
    if open {
        let mut list = view::menu::Menu::new(width).select_rows();
        let presets = o.presets.iter().filter_map(|preset| {
            let id = preset["id"].as_str()?;
            Some((Some(id), preset["name"].as_str().unwrap_or(id).to_owned()))
        });
        for (preset, title) in presets.chain(custom_allowed.then(|| (None, tr("自定义供应商"))))
        {
            let id = preset.unwrap_or("custom");
            let pick = preset.map(str::to_owned);
            list = list
                .item(
                    format!("onboarding-vendor-preset-{id}"),
                    title,
                    move |s: &mut State| {
                        s.edits.remove(view::SELECT_OPEN);
                        if !s.onboarding.busy {
                            s.onboarding.pick_vendor_preset(pick.clone());
                        }
                    },
                )
                .lead(
                    mark(id)
                        .key(format!("onboarding-vendor-mark-{id}"))
                        .a11y_hidden(),
                )
                .checked(preset == o.vendor_preset.as_deref());
        }
        layer.extend(view::hung_menu(s, k, SELECT, &label, list, width));
    }
    let trigger = view::select_trigger(
        k,
        row()
            .key("onboarding-vendor-trigger")
            .w_full()
            .label(label)
            .a11y_value(name.to_owned()),
        row()
            .center_y()
            .gap(8.0)
            .child(
                mark(active_id)
                    .key(format!("onboarding-vendor-active-mark-{active_id}"))
                    .a11y_hidden(),
            )
            .child(
                text(name)
                    .font(theme::font(k, 13.0, 400.0))
                    .color(k.c.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            ),
        open,
        busy,
        |s| view::toggle_select(s, SELECT),
    );
    let key_optional = active.is_some_and(crate::composition::models::is_key_optional_vendor);
    let chosen = !busy && (active.is_some() || custom_allowed);
    let ready = chosen && o.vendor_ready();
    // What Continue still waits for.
    let missing = if ready {
        None
    } else if active.is_none() && o.vendor_url.text.trim().is_empty() {
        Some("onboarding-vendor-url")
    } else if o.vendor_key.text.trim().is_empty()
        && (active.is_some() || crate::model::api_address(&o.vendor_url.text).is_some())
    {
        Some("onboarding-vendor-key")
    } else {
        None
    };
    let keys_page = active
        .and_then(|preset| preset["keys_page"].as_str())
        .filter(|_| !key_optional)
        .filter(|raw| {
            url::Url::parse(raw).is_ok_and(|url| {
                url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
            })
        })
        .map(str::to_owned);
    let alert = |message: &str| field_error(k, message).key("onboarding-vendor-error");
    let vendor_input = |key: &'static str,
                        name: &str,
                        value: &TextEdit,
                        edit: fn(&mut Onboarding) -> &mut TextEdit,
                        error: Option<&str>| {
        let label = tr(name);
        let input = TextInput::new(value)
            .label(label.clone())
            .width(None)
            .height(32.0)
            .invalid(error.is_some())
            .disabled(busy)
            .on_edit(move |s: &mut State| edit(&mut s.onboarding))
            .on_change(|s: &mut State, _| s.onboarding.vendor_error = None)
            .on_submit(view::panels::on_submit(ready, |s| {
                s.onboarding.submit_vendor_key()
            }))
            .plain()
            .build(k);
        let state = state(s, key, value);
        let state = state
            .invalid(state.invalid || error.is_some())
            .disabled(busy);
        col()
            .w_full()
            .gap(4.0)
            .child(field(
                k,
                label,
                false,
                theme::well_state(k, input, state).key(key),
            ))
            .children(error.map(alert))
    };
    let mut form = col()
        .key("onboarding-vendor-form")
        .w_full()
        .gap(12.0)
        .child(trigger);
    if active.is_none() {
        let error = (o.vendor_error.is_none()
            && !o.vendor_url.focused
            && !o.vendor_url.text.trim().is_empty()
            && crate::model::api_address(&o.vendor_url.text).is_none())
        .then(|| tr("接口地址需以 https:// 开头，或使用本地 http://localhost"));
        form = form.child(vendor_input(
            "onboarding-vendor-url",
            "API 地址",
            &o.vendor_url,
            |o| &mut o.vendor_url,
            error.as_deref(),
        ));
    }
    if key_optional {
        let guidance = match active_id {
            "ollama" => {
                "本地运行 Ollama，无需 API Key；请先在本机启动 Ollama，点击连接即可自动拉取已下载模型。"
            }
            "lmstudio" => {
                "本地运行 LM Studio，无需 API Key；请在 LM Studio 开启本地服务后点击连接。"
            }
            _ => "",
        };
        if !guidance.is_empty() {
            form = form.child(
                text(tr(guidance))
                    .key("onboarding-vendor-local-guidance")
                    .font(crate::theme::font(k, 13.0, 400.0))
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            );
        }
        form = form.children(o.vendor_error.as_deref().map(alert));
    } else {
        form = form.child(vendor_input(
            "onboarding-vendor-key",
            "API Key",
            &o.vendor_key,
            |o| &mut o.vendor_key,
            o.vendor_error.as_deref(),
        ));
    }
    if let Some(url) = keys_page {
        form = form.child(row().w_full().child(external(
            k,
            "onboarding-vendor-keys-page",
            &tr("获取 API Key"),
            url,
        )));
    }
    let save_caption = if key_optional {
        tr("连接本地模型")
    } else {
        tr("继续")
    };
    form.child(primary(
        k,
        "onboarding-vendor-save",
        &save_caption,
        !(ready || (chosen && missing.is_some())),
        move |s| match missing {
            Some(key) => ask_for(s, key, |s| {
                if key == "onboarding-vendor-url" {
                    &mut s.onboarding.vendor_url
                } else {
                    &mut s.onboarding.vendor_key
                }
            }),
            None => s.onboarding.submit_vendor_key(),
        },
    ))
}

/// Choose the CLI for the main Bot.
fn model_row(
    k: &Kit,
    item: &Value,
    platform: &str,
    width: f32,
    selected: bool,
    busy: bool,
) -> Option<El> {
    let id = item["id"].as_str()?.to_owned();
    let name = if platform == "windows" && id == "opencode" {
        "OpenCode\u{2003}DeepSeek V4.1 Flash Free".to_owned()
    } else {
        item["name"].as_str().unwrap_or(&id).to_owned()
    };
    let state = if item["installed"] != true {
        tr("未安装")
    } else if item["signed_in"] != true {
        tr("需要登录")
    } else {
        tr("已连接")
    };
    let connected = connected_cli(item);
    let title_font = crate::theme::font(k, 15.0, 600.0);
    let status_font = crate::theme::font(k, 12.0, 500.0);
    // Reserve room for the check even on unselected CLIs so selection never moves a row.
    let fixed = 2.0 * 12.0 + 32.0 + 2.0 * 12.0 + if id == "opencode" { 0.0 } else { 28.0 };
    let stack = fixed
        + rune::text::measure(&name, &[], title_font, None).0
        + rune::text::measure(&state, &[], status_font, None).0
        > width;
    let title = text(name.clone())
        .font(title_font)
        .color(k.c.text_base)
        .min_w(0.0)
        .wrap_anywhere();
    let status = text(state).font(status_font).color(if connected {
        k.c.success.fg
    } else {
        k.c.text_muted
    });
    let labels = if stack {
        col().gap(2.0).child(title).child(status)
    } else {
        row()
            .gap(12.0)
            .center_y()
            .child(title.grow(1.0))
            .child(status)
    };
    let row = if id == "opencode" {
        row().w_full().center_y()
    } else {
        let pick = id.clone();
        crate::view::list_row::pressable(k, selected)
            .role("radio")
            .label(&name)
            .checked(selected)
            .focusable(!busy)
            .disabled(busy)
            .on_press(move |s: &mut State| {
                if !s.onboarding.busy {
                    s.onboarding.picked = Some(pick.clone());
                }
            })
    };
    let row = row
        .key(format!("onboarding-provider-{id}"))
        .min_h(52.0)
        .px(12.0)
        .gap(12.0)
        .child(crate::view::panels::providers::brands::tile(&id, 32.0, k))
        .child(labels.grow(1.0).min_w(0.0))
        .children(
            (selected && id != "opencode")
                .then(|| icon(&crate::view::icons::CHECK, 16.0).color(k.c.text_accent)),
        );
    Some(row)
}

/// Rises and fades in, `delay` seconds after it mounts; leaves at once, so the shot it
/// belongs to never overlaps the next one.
pub(super) fn arrive(element: El, delay: f32) -> El {
    element
        .transition(rune::Transition::asymmetric(
            rune::Transition::offset(0.0, 14.0).combined(rune::Transition::opacity()),
            rune::Transition::none(),
        ))
        .enter_delay(delay)
}

/// The greeting behind the avatar dialog, then the Main Bot form.
pub(super) fn bot_view(s: &State, k: &Kit, frame: El, notes: Vec<El>, width: f32) -> El {
    let o = &s.onboarding;
    let busy = o.busy;
    let save_bot = when(!busy && o.bot_ready(), |s| s.onboarding.save_bot());
    if o.stage != BotStage::Details {
        let hello = header(s, k, &tr("一起设置你的主 Bot 吧！"), width);
        return col()
            .w_full()
            .center()
            .min_h(320.0)
            .child(arrive(hello.max_w(width), 0.0));
    }
    let identity = row()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .center_y()
        .child(el().grow(1.0).min_w(0.0).child(input(
            s,
            k,
            "onboarding-bot-name",
            &tr("名字"),
            &o.bot_name,
            |o| &mut o.bot_name,
            save_bot,
        )))
        .child(crate::view::icon_button_off(
            "onboarding-random-name",
            tr("随机名字"),
            &crate::view::icons::REFRESH,
            28.0,
            k,
            busy,
            |s: &mut State| {
                if let Some(i) = random_index(NAMES.len()) {
                    s.onboarding.bot_name = TextEdit::new(NAMES[i]);
                }
            },
        ));
    let developer = crate::theme::Toggle::new(s.developer)
        .label(tr("开发者模式"))
        .disabled(busy)
        .on_toggle(|s: &mut State| s.developer = !s.developer)
        .build(k)
        .w_full()
        .px(12.0)
        .min_h(46.0)
        .key("onboarding-developer");
    let panel = crate::theme::card(k);
    let panel = if crate::theme::is_solid(k) || crate::theme::is_clay(k) {
        panel
    } else {
        panel
            .fill(crate::theme::mix_srgb(
                k.c.bg_base,
                Color::WHITE,
                if k.dark { 0.055 } else { 0.92 },
            ))
            .border(1.0, crate::theme::separator(k))
    };
    let mut form = panel
        .role("group")
        .label(tr("主 Bot"))
        .key("onboarding-bot-form")
        .child(header(s, k, &tr("主 Bot"), width - 24.0).padding(12.0))
        .child(crate::theme::hairline(k))
        .child(identity)
        .child(crate::theme::hairline(k))
        .child(developer);
    if o.needs_file_consent() {
        let full_label = if o.local_only {
            "允许此 Bot 读写这台电脑上的文件"
        } else {
            "允许此 Bot 读写主服务器上的所有文件"
        };
        let mut consent = col().w_full().gap(4.0).padding(12.0).child(
            Checkbox::new(o.allow_full)
                .label(genmubot_client_core::i18n::t(full_label, &[]))
                .on_toggle(|s: &mut State| s.onboarding.allow_full = !s.onboarding.allow_full)
                .build(k)
                .key("onboarding-full"),
        );
        // Done stays off until the box is ticked, so say why.
        if !o.allow_full {
            consent = consent.child(
                label(
                    k,
                    &tr("在 Windows 上，Bot 需要这项权限才能工作。勾选后才能完成。"),
                )
                .key("onboarding-full-hint"),
            );
        }
        form = form.child(crate::theme::hairline(k)).child(consent);
    }
    let card = col()
        .w_full()
        .gap(16.0)
        .key("onboarding-shot-details")
        .child(arrive(form, 0.04))
        .child(arrive(
            primary(
                k,
                "onboarding-open",
                &tr("完成"),
                busy || !o.bot_ready(),
                |s| s.onboarding.save_bot(),
            ),
            0.10,
        ));
    frame.child(card).children(notes)
}

pub(super) fn models_back(k: &Kit, busy: bool) -> El {
    actions([button(
        k,
        "onboarding-appearance-back",
        &tr("返回模型设置"),
        busy,
        back_to_models,
    )])
}

pub(super) fn back_to_models(s: &mut State) {
    crate::view::panels::appearance::close_colour_card(s);
    let o = &mut s.onboarding;
    if !o.busy {
        o.look.cancel_edit();
        o.phase = Phase::Models;
        o.open_model_page(ModelPage::Choices);
        o.call(Call::Providers);
    }
}

pub(super) fn back_to_look(s: &mut State) {
    let o = &mut s.onboarding;
    if !o.busy {
        o.look.cancel_edit();
        o.look_step();
    }
}

pub(super) fn avatar_dialog(s: &State, k: &Kit, view: [f32; 2]) -> Vec<El> {
    use crate::view::{bot_avatar, panels};

    let o = &s.onboarding;
    bot_avatar::Dialog {
        look: &o.look,
        choices: bot_avatar::Choices::Appearance,
        disabled: o.busy,
        edit: |s| &mut s.onboarding.look,
        use_robot: |_| {},
        close: |s| {
            if s.onboarding.stage == BotStage::Look {
                back_to_look(s);
            } else {
                s.onboarding.look.cancel_edit();
            }
        },
        buttons: [
            panels::action(k, "onboarding-back-look", "返回", o.busy, back_to_look),
            panels::primary(
                k,
                "onboarding-look-done",
                "继续",
                o.busy || !o.look.valid(),
                |s| {
                    s.onboarding.look.finish_edit();
                    s.onboarding.stage = BotStage::Details;
                },
            ),
        ],
        error: s.error.as_deref(),
    }
    .build(s, k, view)
}

/// What to do while the account's primary is offline: the page joins it once it answers.
pub(super) fn offline_hint(o: &Onboarding) -> Option<String> {
    if !o.primary_offline() || o.workbenches() {
        return None;
    }
    let name = o
        .hosts
        .iter()
        .find(|host| o.primary.as_deref().is_some_and(|id| host["id"] == id))
        .and_then(|host| host["name"].as_str())
        .and_then(crate::view::usable_server_name)
        .filter(|name| *name != "Genmubot");
    Some(match name {
        Some(name) => genmubot_client_core::i18n::t(
            "在「{0}」上打开 Genmubot，连上后这里会自动进入。",
            &[name],
        ),
        None => tr("在主服务器那台电脑上打开 Genmubot，连上后这里会自动进入。"),
    })
}

pub(crate) fn view(s: &State, k: &Kit, reduced: bool, (width, height): (f32, f32)) -> Option<El> {
    let o = &s.onboarding;
    if s.snapshot_preview
        && !s.startup_update
        && s.fatal.is_none()
        && s.error.is_none()
        && (!o.active() || o.is_quiet_startup())
    {
        return None;
    }
    // Signed in, but the workbench's appearance is still loading: keep the bouncing Bots.
    let holding = !o.active()
        && !s.settled
        && !s.snapshot_preview
        && s.error.is_none()
        && crate::controller::settling(s);
    if !o.active() && !holding {
        return None;
    }
    let quiet = (o.quiet || holding) && o.error.is_none() && s.error.is_none();
    let language = o.language_first && o.phase == Phase::Login;
    if quiet && !language && o.completed.is_none() {
        return Some(crate::view::startup(s, k, reduced, (width, height)));
    }
    let dark = k.dark;
    let [top, right, bottom, left] = safe_area();
    let window_width = width - left - right;
    let window_height = height - top - bottom;
    // Its own asking about an offline primary leaves the page as it is.
    let busy = o.busy && !o.polling;
    let heading = match o.phase {
        Phase::Starting => tr("正在启动…"),
        Phase::Login => tr("登录 GenmuID"),
        Phase::Browser => tr("在浏览器中登录"),
        Phase::Verify => String::new(),
        Phase::Consent => tr("使用条款与隐私政策"),
        Phase::Team => tr("团队登录"),
        Phase::Servers if o.workbenches() => tr("工作台"),
        Phase::Servers => tr("选择服务器"),
        Phase::Models => match o.model_page {
            ModelPage::Choices => tr("连接模型"),
            ModelPage::Free => tr("使用免费模型"),
            ModelPage::Subscription => tr("使用我的 AI 订阅"),
            ModelPage::Api => tr("使用 API Key"),
        },
        Phase::Look => tr("外观"),
        Phase::Bot => tr("设置你的主 Bot"),
        Phase::Inactive => String::new(),
    };
    let model_width = if o.phase == Phase::Models && o.model_page == ModelPage::Choices {
        model_card_width(k, o, false)
    } else {
        0.0
    };
    let compact_models =
        o.phase == Phase::Models && model_width.max(400.0) > window_width - 2.0 * CARD_MARGIN;
    let compact_form = matches!(o.phase, Phase::Servers | Phase::Look | Phase::Bot)
        && window_width - 2.0 * CARD_MARGIN < 440.0;
    let margin = if compact_models || compact_form {
        8.0
    } else {
        CARD_MARGIN
    };
    let available = window_width - 2.0 * margin;
    let short_models = compact_models
        && o.model_page == ModelPage::Choices
        && model_card_width(k, o, true) > available;
    let standard_width = (window_width * 0.34).clamp(400.0, 460.0).max(model_width);
    let look_width = (window_width * 0.44).clamp(440.0, 540.0);
    // Leave space for the swatches even on a narrow phone.
    let padding = if compact_models && o.model_page == ModelPage::Api {
        // Keep the focus halo inside the same safe margin as the other controls.
        COMPACT_PADDING + crate::theme::RING
    } else if compact_models || compact_form {
        COMPACT_PADDING
    } else if window_width < 360.0 && o.language_first {
        CARD_MARGIN
    } else {
        CARD_PADDING
    };
    let inner = |width: f32| width.min(available) - 2.0 * padding;
    let base = || {
        let card = col()
            .key("onboarding-card")
            .w_full()
            .padding(padding)
            .gap(12.0);
        if o.phase == Phase::Look {
            return crate::theme::surface(card, s, k, 21);
        }
        card.radius(crate::theme::radius::XL)
            .fill(k.c.bg_base)
            .border(0.5, k.c.border_muted)
            .shadow(
                24.0,
                64.0,
                Color::BLACK.alpha(if dark { 0.4 } else { 0.14 }),
            )
    };
    // Signing in is the Account Centre's card: its wordmark, no app header.
    let account = matches!(
        o.phase,
        Phase::Starting | Phase::Login | Phase::Browser | Phase::Verify | Phase::Consent
    );
    let mut card = if o.phase == Phase::Bot {
        base()
    } else if o.phase == Phase::Team {
        base().child(team_heading(k, &heading, busy))
    } else if account {
        // A phone signs in on GenmuSDK's page, which carries the wordmark: one is enough.
        let card = if PHONE {
            base()
        } else {
            base().child(wordmark(k))
        };
        if matches!(o.phase, Phase::Login | Phase::Browser | Phase::Verify) {
            card
        } else {
            // Under the wordmark a full-size heading competes with it.
            card.child(sub_heading(k, heading.clone()).wrap_anywhere())
        }
    } else {
        let refresh = o.phase == Phase::Servers && !o.server_lookup_failed;
        let width = inner(if o.phase == Phase::Look {
            look_width
        } else {
            standard_width
        });
        let heading = header(s, k, &heading, width - if refresh { 40.0 } else { 0.0 });
        let heading = if refresh {
            heading.child(
                crate::view::icon_key::icon_key_in(
                    "onboarding-refresh",
                    tr("刷新"),
                    &crate::view::icons::REFRESH,
                    28.0,
                    k,
                    crate::view::icon_key::Look::default().disabled(busy),
                    |s: &mut State| {
                        if !s.onboarding.busy {
                            s.onboarding.call(Call::Hosts);
                        }
                    },
                    |base| base,
                )
                .help(tr("刷新")),
            )
        } else {
            heading
        };
        base().child(heading)
    };
    let mut select_layer = Vec::new();
    let model_back = || {
        actions([button(
            k,
            "onboarding-models-back",
            &tr("返回"),
            busy,
            |s| s.onboarding.open_model_page(ModelPage::Choices),
        )])
    };
    match o.phase {
        Phase::Starting => {
            if o.error.is_some() || s.error.is_some() {
                card = card.child(primary(
                    k,
                    "onboarding-retry-session",
                    &tr("重试"),
                    busy,
                    |s| {
                        if s.onboarding.local_only {
                            s.onboarding.call(Call::ConnectLocal);
                        } else {
                            s.onboarding.queue(Request::Session { restore: true });
                        }
                    },
                ));
            } else {
                card = card.child(label(k, &genmubot_client_core::i18n::t_server(&s.status)));
            }
        }
        Phase::Browser => {
            // The account's mark in a white disc, a ring turning round it while the browser
            // has the owner; then where they went.
            let mark = o
                .browser_via
                .map_or_else(|| el().a11y_hidden(), |via| providers::logo(s, via));
            let waiting = el()
                .size(WAIT_RING, WAIT_RING)
                .center()
                .child(crate::view::parts::spinner(k, WAIT_RING).absolute(0.0, 0.0))
                .child(
                    el().size(WAIT_DISC, WAIT_DISC)
                        .center()
                        .radius(crate::theme::radius::PILL)
                        .fill(Color::WHITE)
                        .border(1.0, color("#17171c").alpha(0.12))
                        .child(mark),
                );
            card = card.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .center()
                    .child(waiting.mb(10.0))
                    .child(sub_heading(k, heading.clone()).align(rune::Align::Center)),
            );
            if let Some((id, url)) = &o.browser {
                let (id, url) = (id.clone(), url.clone());
                card = card.child(
                    actions([
                        styled_button(
                            k,
                            "onboarding-reopen-browser",
                            &tr("重新打开"),
                            false,
                            ButtonVariant::Neutral,
                            move |s| s.onboarding.browser_open = Some(url.clone()),
                        ),
                        button(
                            k,
                            "onboarding-cancel-browser",
                            &tr("取消"),
                            busy,
                            move |s| s.onboarding.call(Call::BrowserCancel(id.clone())),
                        ),
                    ])
                    .pt(8.0),
                );
            }
        }
        // GenmuSDK's page is open while busy; the button brings it back once it was closed.
        Phase::Login if PHONE => {
            if !busy {
                card = card.child(primary(
                    k,
                    "onboarding-auth",
                    &tr("登录 Genmu 账号"),
                    false,
                    |s| s.onboarding.call(Call::Login),
                ));
                card = card.child(pill_button(
                    k,
                    "onboarding-team",
                    &tr("团队登录"),
                    false,
                    |s| s.onboarding.open_team(None),
                ));
            }
        }
        Phase::Login => {
            card = card
                .child(input(
                    s,
                    k,
                    "onboarding-email",
                    &tr("邮箱地址"),
                    &o.email,
                    |o| &mut o.email,
                    when(!busy, sign_in),
                ))
                .child(primary(
                    k,
                    "onboarding-auth",
                    &tr("登录或注册"),
                    busy,
                    sign_in,
                ))
                .child(or_line(k))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .children(
                            [("google", "Google"), ("apple", "Apple")]
                                .into_iter()
                                .map(|(id, name)| provider_button(s, k, id, name, busy)),
                        )
                        // A sub-account's company agreed to the terms; its page has no tick.
                        .child(way_in(
                            k,
                            "onboarding-team",
                            tr("团队登录"),
                            rune::icon(&crate::view::icons::USERS, 20.0)
                                .color(color("#17171c"))
                                .a11y_hidden(),
                            tr("团队"),
                            busy,
                            |s| s.onboarding.open_team(None),
                        )),
                )
                .child(terms(k, o.terms));
        }
        Phase::Team => card = team_page(s, k, card, o),
        Phase::Verify => {
            card = card
                .child(input_with(
                    s,
                    k,
                    "onboarding-code",
                    &tr("六位验证码"),
                    &o.code,
                    |o| &mut o.code,
                    |field| {
                        let Some(recipient) = &o.code_recipient else {
                            return field;
                        };
                        let field = field.description(genmubot_client_core::i18n::t(
                            "验证码已发送到 {0}",
                            &[recipient],
                        ));
                        if !o.code.text.is_empty() {
                            return field;
                        }
                        let card = standard_width.min(available);
                        let padding = k
                            .metrics
                            .field
                            .unwrap_or_else(|| rune_kit::FieldMetrics::kit(k))
                            .padding_x;
                        let room =
                            card - 2.0 * CARD_PADDING - INPUT_INSET - padding.max(6.0) - padding;
                        let hint =
                            crate::theme::font(k, 13.0, 400.0).lh(crate::theme::line(k, 22.0));
                        field
                            .placeholder(code_hint(recipient, hint, room))
                            .text_style(hint)
                    },
                    when(!busy, verify),
                ))
                .child(primary(k, "onboarding-auth", &tr("继续"), busy, verify))
                .child(actions([
                    button(
                        k,
                        "onboarding-resend",
                        &tr("重新发送"),
                        busy || !o.can_resend(),
                        |s| s.onboarding.resend_code(),
                    ),
                    change_email(k, busy),
                ]));
        }
        Phase::Consent => {
            let open_index = o.policy_open;
            card = card
                .children(policy_disclosures(
                    k,
                    "onboarding-policy",
                    o.policies.iter().map(|(n, b)| (n.as_str(), b.as_str())),
                    |index, _| open_index == Some(index),
                    |s, index, _| {
                        let o = &mut s.onboarding;
                        o.policy_open = (o.policy_open != Some(index)).then_some(index);
                    },
                ))
                .child(terms(k, o.terms))
                .child(primary(
                    k,
                    "onboarding-auth",
                    &tr("继续"),
                    busy || !o.terms || o.consent_attempt.is_none(),
                    |s| {
                        if let Some(attempt) = s.onboarding.consent_attempt.clone() {
                            s.onboarding.call(Call::Consent(attempt));
                        }
                    },
                ))
                .child(actions([change_email(k, busy)]));
        }
        Phase::Servers => 'servers: {
            use crate::view::panels::{
                confirm_offline_team_removal, owned_team_rows, owned_team_server_settings,
            };

            if o.server_lookup_failed {
                card = card
                    .child(label(k, &tr("GenmuID 已登录，主服务器连接未完成。")))
                    .child(actions([
                        button(k, "onboarding-refresh", &tr("重试"), busy, |s| {
                            s.onboarding.call(Call::Session)
                        }),
                        button(k, "onboarding-signout", &tr("换个账号"), busy, |s| {
                            s.onboarding.call(Call::SignOut)
                        }),
                    ]));
                break 'servers;
            }

            if let Some(id) = &o.offline_team_deletion
                && let Some(team) = o.owned_teams["teams"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|team| team["id"] == id.as_str() && team["deleting"] == true)
            {
                let id = id.clone();
                let name = team["name"].as_str().unwrap_or_default();
                card = card.child(confirm_offline_team_removal(
                    s,
                    k,
                    name,
                    |s| s.onboarding.offline_team_deletion = None,
                    move |s| {
                        s.onboarding.offline_team_deletion = None;
                        s.onboarding.call(Call::RetryTeamDeletion {
                            id: id.clone(),
                            erase_nas: false,
                        });
                    },
                ));
                break 'servers;
            }
            if let Some(settings) = owned_team_server_settings(s, k, &o.owned_teams, busy, |s| {
                s.onboarding.call(Call::Hosts);
            }) {
                card = card.child(settings);
                break 'servers;
            }
            let mut list = col().w_full().gap(8.0);
            let presence = |online: bool| {
                if online {
                    (k.c.success.fg, tr("在线"))
                } else {
                    (k.c.text_muted, tr("离线"))
                }
            };
            list = list.children(
                o.owned_teams["teams"]
                    .as_array()
                    .filter(|teams| !teams.is_empty())
                    .map(|_| {
                        owned_team_rows(
                            k,
                            &o.owned_teams,
                            busy,
                            |s, id| s.onboarding.call(Call::ResumeOwnedTeam(id)),
                            |s, id, online| {
                                if online {
                                    s.onboarding.call(Call::RetryTeamDeletion {
                                        id,
                                        erase_nas: true,
                                    });
                                } else {
                                    s.onboarding.offline_team_deletion = Some(id);
                                }
                            },
                        )
                    }),
            );
            for host in &o.hosts {
                let Some(id) = host["id"].as_str().map(str::to_owned) else {
                    continue;
                };
                let online = host["online"] == true;
                let personal = host["workbench"] == true;
                let name = host["name"]
                    .as_str()
                    .and_then(crate::view::usable_server_name)
                    .unwrap_or_default();
                let title = if personal && !name.is_empty() {
                    name.to_owned()
                } else if name.is_empty() || name == "Genmubot" {
                    tr("主服务器")
                } else {
                    format!("{}\u{2003}{name}", tr("主服务器"))
                };
                let glyph = if personal && host["cloud"] != true {
                    &crate::view::icons::MONITOR_BOLD
                } else {
                    &crate::view::icons::SERVER_BOLD
                };
                let detail = if host["local"] == true {
                    (k.c.text_muted, tr("这台电脑"))
                } else if host["expired"] == true {
                    (k.c.text_muted, tr("已到期"))
                } else {
                    presence(online)
                };
                list = list.child(choice(
                    k,
                    &format!("onboarding-host-{id}"),
                    glyph,
                    title,
                    Some(detail),
                    busy || !online
                        || (!personal && o.primary.as_ref().is_some_and(|primary| primary != &id)),
                    move |s| s.onboarding.select(Some(id.clone())),
                ));
            }
            let sign_out = || {
                choice(
                    k,
                    "onboarding-signout",
                    &crate::view::icons::LOG_OUT_BOLD,
                    tr("换个账号"),
                    None,
                    busy,
                    |s| s.onboarding.call(Call::SignOut),
                )
            };
            if PHONE {
                // A phone can open a personal workbench but cannot host one.
                if o.hosts.is_empty() {
                    card = card.child(label(
                        k,
                        &tr("先在电脑上打开 Genmubot，用同一账号登录并保持在线，再回到这里刷新。"),
                    ));
                }
                card = card.child(list.child(sign_out()));
                if let Some(hint) = offline_hint(o) {
                    card = card.child(label(k, &hint));
                }
            } else {
                if !o.workbenches() && o.primary.is_none() {
                    list = list.child(choice_card(
                        k,
                        "onboarding-local",
                        &crate::view::icons::MONITOR_BOLD,
                        tr("使用本设备"),
                        ChoiceDetail::note(tr("这台电脑成为主服务器，你的 Bot 在这里运行")),
                        busy || o.moving["state"] == "working",
                        |s| s.onboarding.select(None),
                    ));
                } else if o.can_take_over() {
                    // Not a second primary: the relay hands this one's role over, and the old
                    // one stops taking work if it ever comes back (`view::panels::primary_server`).
                    list = list.child(choice(
                        k,
                        "onboarding-replace",
                        &crate::view::icons::MONITOR_BOLD,
                        tr("换成这台电脑"),
                        None,
                        busy || o.moving["state"] == "working",
                        |s| {
                            let onboarding = &mut s.onboarding;
                            if onboarding.recovering.take().is_none() {
                                onboarding.recovering = onboarding.primary.clone();
                            }
                        },
                    ));
                }
                card = card.child(list.child(sign_out()));
                if let Some(hint) = offline_hint(o) {
                    card = card.child(label(k, &hint));
                }
                if let Some(words) = s.hooks.navigation().primary_server_words(&o.moving) {
                    card = card.child(label(k, &words));
                } else if o.recovering.is_some() && o.can_take_over() {
                    card = card
                        .child(label(
                            k,
                            &tr("原来的主服务器会被换下，以后开机也不再接活。Bot、对话和文件从它的备份文件夹恢复；没有备份就从空开始。"),
                        ))
                        .child(actions([
                            crate::theme::Button::new(tr("从备份恢复"))
                                .variant(ButtonVariant::GhostMuted)
                                .control_size(ControlSize::Large)
                                .disabled(busy)
                                .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                                    crate::view::panels::pick_folder(
                                        s,
                                        tx,
                                        "选择备份文件夹",
                                        |s, folder| s.onboarding.take_over(json!({"from": folder})),
                                    )
                                })
                                .build(k)
                                .key("onboarding-move-backup"),
                            button(k, "onboarding-move-empty", &tr("从空开始"), busy, |s| {
                                s.onboarding.take_over(json!({"empty": true}))
                            }),
                        ]));
                }
            }
        }
        Phase::Models if o.job.is_some() => {
            let waiting = o.job_status["stage"] == "signing_in";
            let confirming = o.job_status["confirming"] == true;
            card = card.child(label(
                k,
                &if confirming {
                    tr("已提交，等 CLI 确认…")
                } else if waiting {
                    tr("等待授权…")
                } else {
                    tr("正在安装或检查模型…")
                },
            ));
            if let Some(url) = o.job_status["url"]
                .as_str()
                .and_then(|raw| auth_url(o.provider.as_deref().unwrap_or(""), raw))
            {
                card = card.child(
                    styled_button(
                        k,
                        "onboarding-browser",
                        &tr("在浏览器授权"),
                        false,
                        ButtonVariant::Submit,
                        move |s| s.dispatch(crate::model::Action::OpenUrl(url.clone())),
                    )
                    .w_full(),
                );
            }
            if let Some(code) = o.job_status["code"].as_str() {
                card = card.child(
                    text(code.to_owned())
                        .font(crate::theme::font(k, 20.0, 700.0))
                        .color(k.c.text_base)
                        .selectable(true),
                );
            }
            if waiting && o.job_status["takes_code"] == true {
                card = card
                    .child(input(
                        s,
                        k,
                        "onboarding-cli-code",
                        &tr("授权码"),
                        &o.cli_code,
                        |o| {
                            o.cli_revision = o.cli_revision.saturating_add(1);
                            &mut o.cli_code
                        },
                        when(!busy, submit_cli_code),
                    ))
                    .child(primary(
                        k,
                        "onboarding-cli-code-submit",
                        &tr("提交授权码"),
                        busy,
                        submit_cli_code,
                    ));
            }
            if !confirming && let Some(answer) = o.cli_feedback() {
                card = card.child(label(k, &answer));
            }
            card = card.child(actions([button(
                k,
                "onboarding-cancel",
                &tr("取消"),
                busy,
                |s| {
                    if let Some(provider) = s.onboarding.provider.clone() {
                        s.onboarding.call(Call::Cancel(provider));
                    }
                },
            )]));
        }
        Phase::Models if o.model_page == ModelPage::Choices => {
            card = card.gap(8.0);
            if o.offers_free() {
                card = card.child(choice_card(
                    k,
                    "onboarding-models-free",
                    &crate::view::icons::GIFT,
                    if short_models {
                        tr("免费")
                    } else {
                        tr("使用免费模型")
                    },
                    model_hint(k, tr("无需 AI 订阅"), compact_models),
                    busy,
                    |s| s.onboarding.open_model_page(ModelPage::Free),
                ));
            }
            if o.subscriptions().next().is_some() {
                card = card.child(choice_card(
                    k,
                    "onboarding-models-own",
                    &crate::view::icons::CARD,
                    if short_models {
                        tr("订阅")
                    } else {
                        tr("使用我的 AI 订阅")
                    },
                    subscription_marks(k, o, compact_models),
                    busy,
                    |s| s.onboarding.open_model_page(ModelPage::Subscription),
                ));
            }
            if !o.presets.is_empty() {
                card = card.child(choice_card(
                    k,
                    "onboarding-models-api",
                    &crate::view::icons::VAULT_KEY,
                    if short_models {
                        tr("API Key")
                    } else {
                        tr("使用 API Key")
                    },
                    model_hint(k, tr("无需安装 CLI"), compact_models),
                    busy,
                    |s| s.onboarding.open_model_page(ModelPage::Api),
                ));
            }
            if o.providers.is_empty() && o.presets.is_empty() && !busy {
                card = card.child(primary(
                    k,
                    "onboarding-model-refresh",
                    &tr("重新检查"),
                    false,
                    |s| s.onboarding.call(Call::Providers),
                ));
            }
            if !o.local_only {
                card = card.child(actions([crate::theme::Button::new(tr("返回服务器选择"))
                    .variant(ButtonVariant::GhostMuted)
                    .disabled(busy)
                    .on_press(|s| s.onboarding.show_servers())
                    .build(k)
                    .key("onboarding-servers")]));
            }
        }
        Phase::Models if o.model_page == ModelPage::Api => {
            card = card
                .child(vendor_form(
                    s,
                    k,
                    inner(standard_width),
                    busy,
                    &mut select_layer,
                ))
                .child(model_back());
        }
        Phase::Models => {
            if o.model_page == ModelPage::Subscription {
                let rows = o
                    .subscriptions()
                    .filter_map(|item| {
                        let selected = item["id"].as_str() == o.picked.as_deref();
                        model_row(k, item, &o.platform, inner(standard_width), selected, busy)
                    })
                    .collect();
                card = card.child(
                    crate::view::divided(k, rows)
                        .gap(0.5)
                        .role("radiogroup")
                        .label(tr("模型")),
                );
            } else if let Some(free) = o.selected_cli() {
                card = card.children(model_row(
                    k,
                    free,
                    &o.platform,
                    inner(standard_width),
                    false,
                    busy,
                ));
            }
            if let Some(provider) = o.selected_cli() {
                let installed = provider["installed"] == true;
                let connected = connected_cli(provider);
                let name = provider["name"].as_str().unwrap_or("");
                let action = if connected {
                    tr("继续")
                } else if !installed {
                    genmubot_client_core::i18n::t("安装并连接 {0}", &[name])
                } else if o.platform == "windows" && provider["id"] == "opencode" {
                    tr("检查免费模型")
                } else {
                    genmubot_client_core::i18n::t("登录 {0}", &[name])
                };
                card = card.child(primary(k, "onboarding-model-action", &action, busy, |s| {
                    s.onboarding.model_action()
                }));
            }
            card = card.child(model_back());
        }
        Phase::Look => {
            card = card
                .child(crate::view::panels::appearance::colour_controls(
                    s,
                    k,
                    inner(look_width),
                ))
                // Like every other step: the main action first, the way back under it.
                .child(primary(
                    k,
                    "onboarding-appearance-next",
                    &tr("继续"),
                    busy,
                    |s| {
                        crate::view::panels::appearance::close_colour_card(s);
                        s.onboarding.bot_step();
                    },
                ))
                .child(models_back(k, busy));
        }
        Phase::Bot => {}
        Phase::Inactive => {}
    }
    // Desktops have the account switcher; a phone has no other way off a team it cannot reach.
    if PHONE && o.kept_team && matches!(o.phase, Phase::Login | Phase::Team) {
        card = card.child(button(
            k,
            "onboarding-signout",
            &tr("换个账号"),
            busy,
            |s| s.onboarding.call(Call::SignOut),
        ));
    }
    if !PHONE && matches!(o.phase, Phase::Starting | Phase::Login) {
        let locked = busy && o.phase == Phase::Login;
        card = card
            .children(s.accounts.iter().flatten().map(|(number, name, _)| {
                let number = *number;
                pill_button(
                    k,
                    &format!("onboarding-account-{number}"),
                    &genmubot_client_core::i18n::t("切换到 {0}", &[name]),
                    locked,
                    move |s| s.account_request = Some(crate::model::AccountRequest::Switch(number)),
                )
            }))
            .children(s.signed_out_accounts.iter().map(|(number, name)| {
                let number = *number;
                pill_button(
                    k,
                    &format!("onboarding-relogin-{number}"),
                    &format!("{}\u{2003}{name}", tr("重新登录")),
                    locked,
                    move |s| {
                        s.account_request = Some(crate::model::AccountRequest::Relogin(number))
                    },
                )
            }));
        if s.recovering_account && s.accounts.is_some() {
            card = card.child(pill_button(
                k,
                "onboarding-add-account",
                &tr("添加账号"),
                locked,
                |s| s.account_request = Some(crate::model::AccountRequest::Add),
            ));
        }
    }
    let mut notes = Vec::new();
    if let Some(error) = o
        .error
        .as_ref()
        .or_else(|| {
            (o.phase == Phase::Starting)
                .then_some(s.error.as_ref())
                .flatten()
        })
        // The primary's own row already says it is offline.
        // Server errors arrive already translated, so compare in the reader's language.
        .filter(|error| {
            !(o.phase == Phase::Servers
                && genmubot_client_core::i18n::t_server(error)
                    == genmubot_client_core::i18n::t_server("主服务器离线"))
        })
    {
        notes.push(
            text(genmubot_client_core::i18n::t_server(error))
                .font(crate::theme::font(k, 13.0, 400.0))
                .color(crate::theme::danger(k))
                .wrap_anywhere(),
        );
    }
    let card = if language {
        base().child(language_card(s, k, &mut select_layer))
    } else if quiet && let Some(result) = completion(s, k) {
        result
    } else if o.phase == Phase::Bot {
        bot_view(s, k, card, notes, inner(standard_width))
    } else {
        card.children(notes)
    };
    let look_phase = o.phase == Phase::Look && !quiet;
    let card_width = if look_phase {
        look_width
    } else {
        standard_width
    };
    let page = col()
        .w_full()
        .min_h(window_height)
        .center()
        .px(margin)
        .py(32.0)
        .child(col().w_full().max_w(card_width).child(card));
    // Only the incoming page fades. The advancing icon flies independently.
    let page = if let Some(step) = o.setup_index() {
        page.key(format!("setup-page-{step}"))
            .transition(rune::Transition::opacity())
            .transition_motion(
                rune::Curve::tween(0.16, rune::Easing::EASE_OUT),
                rune::Anim::INSTANT,
            )
    } else {
        page
    };
    let mut root = col()
        .key("onboarding-viewport")
        .transition(rune::Transition::none())
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(k.c.page);
    if look_phase {
        root = root
            .child(crate::theme::aurora(s, k, width, height))
            .child(crate::theme::page_probe(s).key("page"));
    }
    root = root.child(crate::view::parts::bare_scrollbar(
        k,
        col()
            .w_full()
            .h_full()
            .min_h(0.0)
            // The backdrop runs under the system bars; the card keeps clear of them.
            .pt(top)
            .pr(right)
            .pb(bottom)
            .pl(left)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(page),
    ));
    if o.phase == Phase::Bot && (o.stage == BotStage::Look || o.look.editing()) {
        root = root.child(
            el().pin(Some(left), Some(top), Some(right), Some(bottom))
                .children(avatar_dialog(s, k, [window_width, window_height])),
        );
    }
    if !look_phase {
        root = root.child(crate::theme::page_probe(s).key("page"));
    }
    if look_phase {
        let colour_layer = crate::view::panels::appearance::colour_card(s, k);
        if !colour_layer.is_empty() {
            root = root.child(
                el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .children(colour_layer),
            );
        }
    }
    if !select_layer.is_empty() {
        root = root.child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .children(select_layer),
        );
    }
    Some(root)
}

/// Counts non-deleting owned teams and collects IDs of those whose host is currently online.
pub(super) fn owned_team_counts(directory: &Value) -> (usize, Vec<String>) {
    let mut total_active = 0usize;
    let mut online = Vec::new();
    if let Some(teams) = directory["teams"].as_array() {
        for team in teams {
            if team["deleting"] == true {
                continue;
            }
            total_active += 1;
            if team["host"]["online"] == true
                && let Some(id) = team["id"].as_str()
            {
                online.push(id.to_owned());
            }
        }
    }
    (total_active, online)
}

/// The team page's title bar: the way back to the sign-in card, then its name.
pub(super) fn team_heading(k: &Kit, heading: &str, busy: bool) -> El {
    row()
        .w_full()
        .gap(4.0)
        .center_y()
        .child(
            el().key("onboarding-team-back")
                .role("button")
                .label(tr("返回"))
                .focusable(!busy)
                .size(28.0, 28.0)
                .radius(crate::theme::radius::SM)
                .hover(crate::theme::hover_fill(k))
                .focus_halo(k, crate::theme::radius::SM)
                .center()
                .child(icon(&crate::view::panels::icons::CHEVRON_LEFT, 16.0).color(k.c.icon_base))
                .on_press(|s: &mut State| {
                    if !s.onboarding.busy {
                        s.onboarding.leave_team();
                    }
                }),
        )
        .child(sub_heading(k, heading.to_owned()).wrap_anywhere())
}

pub(super) fn team_page(s: &State, k: &Kit, card: El, o: &Onboarding) -> El {
    let busy = o.busy;
    if o.account.is_some() {
        let message = if o.error.is_some() {
            tr("团队账号已登录，工作台连接未完成。")
        } else {
            tr("团队账号已登录，正在连接工作台…")
        };
        return card.child(label(k, &message)).child(actions([
            button(k, "onboarding-team-retry", &tr("重试"), busy, |s| {
                s.onboarding.call(Call::TeamResume)
            }),
            button(
                k,
                "onboarding-team-relogin",
                &tr("重新登录"),
                busy,
                |s| {
                    s.onboarding.account = None;
                    s.onboarding.error = None;
                },
            ),
        ]));
    }
    let f = &o.team;
    if let Some(code) = &f.pending {
        return card.child(
            col()
                .w_full()
                .gap(6.0)
                .py(12.0)
                .center()
                .child(
                    text(code.clone())
                        .key("onboarding-team-code")
                        .font(crate::theme::font(k, 32.0, 700.0).tracking(2.0))
                        .color(k.c.text_base)
                        .selectable(true),
                )
                .child(label(k, &tr("等管理员批准这台设备")).align(rune::Align::Center))
                .child(
                    label(k, &tr("把上面的数字告诉管理员，批准后这里会自动继续"))
                        .align(rune::Align::Center),
                ),
        );
    }
    let hooks = crate::hooks::default_hooks();
    let submit = when(!busy, team_submit);
    // Each field is named above it, once: a name inside it would go as soon as it is filled in. The
    // field already carries the name for screen readers. Its longest name is a whole phrase, so
    // the first run's narrow card keeps the names above.
    let named = |name: &str, field: El| {
        col()
            .w_full()
            .gap(4.0)
            .child(label(k, name).a11y_hidden())
            .child(field)
    };
    let company = tr("团队 ID 或主账号 GenmuID");
    let user = tr("子账号");
    let password = tr("密码");
    card.gap(5.5)
        .child(named(
            &company,
            input_with(
                s,
                k,
                "onboarding-team-company",
                &company,
                &f.company,
                |o| &mut o.team.company,
                |field| field.placeholder(""),
                submit,
            ),
        ))
        .children(
            hooks
                .session()
                .team_login()
                .is_some_and(|t| t.company_invalid(&f.company.text))
                .then(|| label(k, &tr("填管理员给你的团队 ID，或主账号的 GenmuID"))),
        )
        .child(crate::theme::hairline(k))
        .child(named(
            &user,
            input_with(
                s,
                k,
                "onboarding-team-user",
                &user,
                &f.user,
                |o| &mut o.team.user,
                |field| field.placeholder(""),
                submit,
            ),
        ))
        .children(
            hooks
                .session()
                .team_login()
                .is_some_and(|t| t.user_invalid(&f.user.text))
                .then(|| label(k, &tr("子账号是 2 到 32 位字母或数字，或邮箱"))),
        )
        .child(crate::theme::hairline(k))
        .child(named(
            &password,
            input_with(
                s,
                k,
                "onboarding-team-password",
                &password,
                &f.password,
                |o| &mut o.team.password,
                |field| field.placeholder(""),
                submit,
            ),
        ))
        .child(crate::theme::hairline(k))
        .child(primary(
            k,
            "onboarding-team-submit",
            &tr("登录"),
            busy,
            team_submit,
        ))
}

pub(super) fn change_email(k: &Kit, busy: bool) -> El {
    button(
        k,
        "onboarding-email-change",
        &tr("换个邮箱"),
        busy,
        |s| {
            s.onboarding.phase = Phase::Login;
            s.onboarding.code_recipient = None;
            s.onboarding.error = None;
            s.onboarding.terms = false;
            s.onboarding.consent_attempt = None;
            s.onboarding.restart_email_attempt = false;
            s.onboarding.code = TextEdit::default();
        },
    )
}
