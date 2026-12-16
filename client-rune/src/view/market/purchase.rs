//! Market purchase actions. The worker accepts typed requests through the owned session.
use super::*;
use genmubot_client_core::Api;
use serde_json::json;

#[cfg(any(test, feature = "fixtures"))]
pub(super) mod scenes;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum EngineChoice {
    #[default]
    Claude,
    Codex,
}

impl EngineChoice {
    pub(super) fn from_requests(requests: &Value) -> Self {
        if requests["provider"] == "codex" {
            Self::Codex
        } else {
            Self::Claude
        }
    }

    pub(super) fn provider(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    fn label(self) -> &'static str {
        super::provider(self.provider())
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Operation {
    SignIn {
        name: String,
    },
    Buy {
        listing: String,
    },
    Install {
        license: String,
        network: bool,
        engine: EngineChoice,
    },
    Report {
        listing: String,
        text: String,
    },
    Review {
        listing: String,
        good: bool,
        text: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Purchase {
    pub session: u32,
    generation: u64,
    operation: Operation,
}

#[cfg(test)]
impl std::fmt::Debug for Purchase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Purchase")
            .field("session", &self.session)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Purchase {
    fn request(&self) -> Result<(String, Value, u64), String> {
        let invalid = || unreadable("市场");
        let path = |part: &str, id: &str, verb: &str| {
            if listing_id(id) && !id.contains('_') {
                Ok(format!("/market/do/{part}/{id}{verb}"))
            } else {
                Err(invalid())
            }
        };
        let empty = || json!({});
        let (path, body, seconds) = match &self.operation {
            Operation::SignIn { name } if !name.is_empty() && name.len() <= 40 => {
                ("/market/signin".into(), json!({"name": name}), 15)
            }
            Operation::Buy { listing } => (path("listings", listing, "/buy")?, empty(), 15),
            Operation::Install {
                license,
                network,
                engine,
            } if listing_id(license) => (
                format!("/market/licenses/{license}/install"),
                json!({"network": network, "provider": engine.provider()}),
                60,
            ),
            Operation::Report { listing, text }
                if !text.is_empty() && text.chars().count() <= 2000 =>
            {
                (
                    path("listings", listing, "/report")?,
                    json!({"text": text}),
                    15,
                )
            }
            Operation::Review {
                listing,
                good,
                text,
            } if text.chars().count() <= 500 => (
                path("listings", listing, "/review")?,
                json!({"good": good, "text": text}),
                15,
            ),
            _ => return Err(invalid()),
        };
        Ok((path, body, seconds))
    }

    pub(crate) fn execute(&self, api: &Api) -> Result<Value, String> {
        if api.session() != Some(self.session) || !api.is_current() {
            return Err(unreadable("市场"));
        }
        let (path, body, seconds) = self.request()?;
        api.post_slow(&path, body, seconds)
    }
}

#[derive(Clone)]
enum Form {
    SignIn,
    Buy {
        id: String,
        name: String,
    },
    Install {
        id: String,
        name: String,
        wants: String,
    },
    Report {
        id: String,
    },
    Review {
        id: String,
    },
}

/// An acquisition/install/review form is open in place of the page.
pub(super) fn editing(s: &State) -> bool {
    s.market.purchase.form.is_some()
}

#[derive(Default)]
pub(super) struct PurchaseState {
    form: Option<Form>,
    input: TextEdit,
    engine: EngineChoice,
    network: bool,
    good: Option<bool>,
    pending: Option<Purchase>,
    error: Option<String>,
    next_install: Option<String>,
}

pub(super) fn pending(s: &State) -> bool {
    s.market.purchase.pending.is_some()
}

pub(super) fn has_active_preedit(state: &PurchaseState) -> bool {
    state.input.preedit().is_some()
}

pub(super) fn keep_hidden(s: &State) -> bool {
    let purchase = &s.market.purchase;
    purchase.pending.is_some() || purchase.next_install.is_some() || purchase.error.is_some()
}

fn available(s: &State) -> bool {
    s.ready
        && !s.busy
        && !pending(s)
        && s.market.session.is_some()
        && s.market.session == s.backend_session
}

pub(super) fn close(s: &mut State) {
    if !pending(s) {
        s.market.purchase.form = None;
        s.market.purchase.input = TextEdit::default();
        s.market.purchase.error = None;
    }
}

fn open(s: &mut State, form: Form) {
    if available(s) {
        close(s);
        s.market.purchase.form = Some(form);
        s.market.purchase.network = false;
        s.market.purchase.engine = EngineChoice::default();
        s.market.purchase.good = None;
    }
}

fn draft(s: &State) -> Option<Purchase> {
    if !available(s) || s.market.purchase.input.preedit().is_some() {
        return None;
    }
    let purchase = &s.market.purchase;
    if purchase.error.is_some() {
        return None;
    }
    let form = purchase.form.as_ref()?;
    if (matches!(form, Form::SignIn) && s.market.connected != Some(false))
        || (matches!(form, Form::Buy { .. } | Form::Install { .. }) && s.market.account.is_null())
    {
        return None;
    }
    let text = purchase.input.text.trim().to_owned();
    let operation = match form {
        Form::SignIn => Operation::SignIn { name: text },
        Form::Buy { id, .. } => Operation::Buy {
            listing: id.clone(),
        },
        Form::Install { id, .. } => Operation::Install {
            license: id.clone(),
            network: purchase.network,
            engine: purchase.engine,
        },
        Form::Report { id } => Operation::Report {
            listing: id.clone(),
            text,
        },
        Form::Review { id } => Operation::Review {
            listing: id.clone(),
            good: purchase.good?,
            text,
        },
    };
    let action = Purchase {
        session: s.market.session?,
        generation: s.market.generation,
        operation,
    };
    action.request().ok()?;
    Some(action)
}

fn submit(s: &mut State) {
    let Some(purchase) = draft(s) else {
        return;
    };
    s.market.purchase.pending = Some(purchase.clone());
    s.market.purchase.error = None;
    s.dispatch(Action::MarketPurchase(purchase));
}

fn refresh_account(s: &mut State) {
    s.market.account_sent = false;
    s.market.account_error = None;
    s.market.account = Value::Null;
}

pub(crate) fn receive(s: &mut State, purchase: &Purchase, reply: Result<Value, String>) -> bool {
    if s.backend_session != Some(purchase.session) || s.market.session != Some(purchase.session) {
        return false;
    }
    let same_view = s.market.generation == purchase.generation
        && s.market.purchase.pending.as_ref() == Some(purchase);
    if same_view {
        s.market.purchase.pending = None;
        let keeps_input = matches!(
            purchase.operation,
            Operation::SignIn { .. } | Operation::Report { .. } | Operation::Review { .. }
        );
        if reply.is_ok() || !keeps_input {
            close(s);
        }
    }
    // A canceled view and an interrupted reply still reconcile once with server state.
    match purchase.operation {
        Operation::SignIn { .. } => {
            s.market.connected = None;
            s.market.status_sent = false;
            s.market.status_error = None;
            refresh_account(s);
        }
        Operation::Buy { .. } | Operation::Install { .. } => refresh_account(s),
        Operation::Review { ref listing, .. } if s.market.selected.as_ref() == Some(listing) => {
            s.market.listing = Value::Null;
            s.market.listing_sent = false;
            s.market.listing_error = None;
        }
        _ => {}
    }
    if !same_view {
        return true;
    }
    match reply {
        Err(error) => s.market.purchase.error = Some(error),
        Ok(value) => match purchase.operation {
            Operation::Buy { .. } => {
                s.market.back();
                s.market.tab = Tab::Owned;
                s.market.purchase.next_install = value["license"]
                    .as_str()
                    .filter(|id| listing_id(id))
                    .map(str::to_owned);
            }
            Operation::Install { .. } => {
                let bot = &value["bot"];
                if let Some(id) = bot["id"].as_str().filter(|id| listing_id(id)) {
                    if !s.bots.iter().any(|known| known["id"] == id) {
                        s.bots.push(bot.clone());
                    }
                    if super::sheet::shown(s) {
                        s.select_bot(id.to_owned());
                    }
                }
            }
            _ => {}
        },
    }
    true
}

pub(super) fn after_account(s: &mut State) -> bool {
    if !available(s)
        || s.market.account.is_null()
        || s.market.purchase.form.is_some()
        || super::seller::is_open(s)
    {
        return false;
    }
    let Some(id) = s.market.purchase.next_install.take() else {
        return false;
    };
    if let Some(license) = array(&s.market.account, "licenses")
        .iter()
        .find(|license| license["id"] == id && can_install(license))
        .cloned()
    {
        open_install(s, &license);
    }
    true
}

fn can_install(license: &Value) -> bool {
    license["bot"].is_null() && license["blocked"] != true
}

fn open_install(s: &mut State, license: &Value) {
    if !can_install(license) {
        return;
    }
    let requests = &license["manifest"]["requests"];
    let wants = super::capabilities(requests);
    open(
        s,
        Form::Install {
            id: str_at(license, "id").into(),
            name: str_at(license, "name").into(),
            wants: wants.join(&tr("、")),
        },
    );
    s.market.purchase.engine = EngineChoice::from_requests(requests);
}

pub(super) fn connect(s: &State, k: &Kit) -> El {
    trigger(s, k, "market-connect", tr("连接"), |s| {
        open(s, Form::SignIn)
    })
}

/// The market-foot buttons: open or install what is held, or acquire for free.
/// None while the account is not read yet, so there is nothing to act on.
pub(super) fn listing_actions(s: &State, item: &Value, k: &Kit) -> Option<El> {
    let id = item["id"].as_str().filter(|id| listing_id(id))?;
    let holding = array(&s.market.account, "licenses")
        .iter()
        .find(|license| license["listing"] == id);
    let actions = row().w_full().gap(8.0);
    if let Some(license) = holding {
        Some(actions.child(license_button(s, license, true, true, k)))
    } else if s.market.account.is_object() {
        let name = str_at(item, "name").to_owned();
        let form = Form::Buy {
            id: id.into(),
            name,
        };
        Some(actions.child(super::web_button(
            "market-buy",
            tr("免费获取"),
            ButtonVariant::Submit,
            ControlSize::Regular,
            None,
            true,
            !available(s),
            k,
            move |s| open(s, form.clone()),
        )))
    } else {
        None
    }
}

pub(super) fn review_entry(s: &State, item: &Value, k: &Kit) -> Option<El> {
    if item["yours"]["can_review"] != true {
        return None;
    }
    let id = item["id"].as_str().filter(|id| listing_id(id))?.to_owned();
    let review = &item["yours"]["review"];
    let label = if review.is_object() {
        "更新评价"
    } else {
        "提交评价"
    };
    let good = review["good"].as_bool();
    let text = str_at(review, "text").to_owned();
    Some(trigger(s, k, "market-review", tr(label), move |s| {
        open(s, Form::Review { id: id.clone() });
        s.market.purchase.good = good;
        s.market.purchase.input = TextEdit::new(&text);
    }))
}

pub(super) fn report_entry(s: &State, item: &Value, k: &Kit) -> Option<El> {
    let id = item["id"].as_str().filter(|id| listing_id(id))?.to_owned();
    Some(danger_link(s, k, "market-report", "举报", move |s| {
        open(s, Form::Report { id: id.clone() });
    }))
}

fn danger_link(
    s: &State,
    k: &Kit,
    key: &str,
    label: &str,
    press: impl Fn(&mut State) + 'static,
) -> El {
    let link = super::super::tinted_link(k, key, &tr(label), crate::theme::danger(k), move |s| {
        if available(s) {
            press(s)
        }
    });
    if available(s) {
        link
    } else {
        link.opacity(0.45)
    }
}

pub(super) fn license_action(s: &State, license: &Value, k: &Kit) -> El {
    license_button(s, license, false, false, k)
}

/// What a held Bot offers: open when installed, otherwise install.
fn license_button(s: &State, license: &Value, block: bool, primary: bool, k: &Kit) -> El {
    let id = str_at(license, "id");
    if !listing_id(id) || license["blocked"] == true {
        return row();
    }
    let size = if block {
        ControlSize::Regular
    } else {
        ControlSize::Small
    };
    let button = |key: String, label: &str, variant, press: Box<dyn Fn(&mut State)>| {
        super::web_button(
            key,
            tr(label),
            variant,
            size,
            None,
            block,
            !available(s),
            k,
            move |s| press(s),
        )
    };
    if let Some(bot) = license["bot"]
        .as_str()
        .filter(|id| s.bots.iter().any(|bot| bot["id"] == *id))
    {
        let bot = bot.to_owned();
        return button(
            format!("market-license-open-{id}"),
            "打开",
            ButtonVariant::Neutral,
            Box::new(move |s| s.select_bot(bot.clone())),
        );
    }
    if can_install(license) {
        let license = license.clone();
        return button(
            format!("market-license-install-{id}"),
            "安装",
            if primary {
                ButtonVariant::Submit
            } else {
                ButtonVariant::Neutral
            },
            Box::new(move |s| open_install(s, &license)),
        );
    }
    row()
}

pub(super) fn feedback(s: &State, k: &Kit) -> Option<El> {
    let error = s.market.purchase.error.as_ref()?;
    Some(
        col()
            .gap(6.0)
            .w_full()
            .child(super::super::notice::danger(k, error))
            .child(small_button(
                "market-action-error-close",
                tr("完成"),
                k,
                |s| s.market.purchase.error = None,
            )),
    )
}

pub(super) fn form(s: &State, k: &Kit) -> Option<Sheet> {
    use super::super::field::field;
    let model = &s.market.purchase;
    let form = model.form.as_ref()?;
    let (title, confirm) = match form {
        Form::SignIn => (tr("连接市场"), tr("连接")),
        Form::Buy { name, .. } => (name.clone(), tr("免费获取")),
        Form::Install { name, .. } => (t("安装 {0}", &[name]), tr("安装")),
        Form::Report { .. } => (tr("举报"), tr("提交举报")),
        Form::Review { .. } => (tr("评价"), tr("提交评价")),
    };
    let mut body = col()
        .key("market-action-form")
        .w_full()
        .gap(12.0)
        .child(heading(title, k));
    match form {
        Form::SignIn => {
            body = body.child(crate::theme::card(k).padding(10.0).child(field(
                k,
                tr("名字"),
                false,
                input(s, "名字", k),
            )))
        }
        Form::Buy { .. } => {
            body = body.child(advice(tr("副本，仅限自用，免费获取"), k));
        }
        Form::Install { wants, .. } => {
            body = body.child(install_options(
                k,
                pending(s),
                model.engine,
                model.network,
                wants,
                |s, engine| s.market.purchase.engine = engine,
                |s| s.market.purchase.network = !s.market.purchase.network,
            ));
        }
        Form::Report { .. } => body = body.child(textarea(s, "哪里有问题", k)),
        Form::Review { .. } => {
            let verdicts = [true, false].into_iter().fold(
                crate::view::choice_group::ChoiceGroup::new("market-verdicts", tr("评价"))
                    .columns()
                    .disabled(pending(s)),
                |group, good| {
                    group.choice(crate::view::choice_group::Choice::new(
                        format!("market-verdict-{good}"),
                        tr(if good { "好评" } else { "差评" }),
                        model.good == Some(good),
                        move |s| s.market.purchase.good = Some(good),
                    ))
                },
            );
            body = body.child(super::super::grouped(
                k,
                vec![
                    verdicts.build(k).mt(6.0).mb(6.0),
                    textarea(s, "评价内容", k).mt(6.0).mb(6.0),
                ],
            ));
        }
    }
    let cancel = foot_button(
        "market-action-cancel",
        tr("取消"),
        ButtonVariant::Ghost,
        pending(s),
        k,
        close,
    );
    let submit = foot_button(
        "market-action-submit",
        confirm,
        ButtonVariant::Submit,
        draft(s).is_none(),
        k,
        submit,
    );
    Some(Sheet::new(body, cancel, Some(submit)))
}

/// What installing someone else's Bot asks: the caution, its engine, and whether it may go online.
pub(super) fn install_options(
    k: &Kit,
    disabled: bool,
    selected: EngineChoice,
    network: bool,
    wants: &str,
    choose: fn(&mut State, EngineChoice),
    toggle_network: fn(&mut State),
) -> El {
    let mut caution = tr("别人写的 Bot，读不到你的文件，不能用连接器和电脑控制");
    if !wants.is_empty() {
        caution.push('\n');
        caution.push_str(&t("想要：{0}", &[wants]));
    }
    let engines = [EngineChoice::Claude, EngineChoice::Codex]
        .into_iter()
        .fold(
            crate::view::choice_group::ChoiceGroup::new("market-engines", tr("运行引擎"))
                .columns()
                .disabled(disabled),
            |group, engine| {
                group.choice(crate::view::choice_group::Choice::new(
                    format!("market-engine-{}", engine.provider()),
                    engine.label(),
                    selected == engine,
                    move |s| choose(s, engine),
                ))
            },
        );
    col().w_full().gap(5.5).child(advice(caution, k)).child(
        crate::theme::card(k)
            .key("market-install-fields")
            .child(
                super::super::field::field(k, tr("运行引擎"), false, engines.build(k))
                    .padding(10.0),
            )
            .child(crate::theme::hairline(k))
            .child(switch_row(
                k,
                "market-network",
                tr("允许联网"),
                network,
                disabled,
                toggle_network,
            ))
            .child(note(tr("你告诉它的内容可能被发出去"), k).px(10.0).pb(8.0)),
    )
}

fn input(s: &State, label: &str, k: &Kit) -> El {
    crate::theme::well(
        k,
        TextInput::new(&s.market.purchase.input)
            .label(tr(label))
            .width(None)
            .disabled(pending(s))
            .on_edit(|s: &mut State| &mut s.market.purchase.input)
            .on_submit(|s: &mut State, _| submit(s))
            .plain()
            .build(k),
        s.market.purchase.input.focused,
    )
    .key("market-action-input")
}

fn textarea(s: &State, label: &str, k: &Kit) -> El {
    let area = crate::view::parts::Textarea::new(&s.market.purchase.input);
    // A report holds at most 2000 characters.
    let area = if label == "哪里有问题" {
        area.limit(2000)
    } else {
        area
    };
    area.label(tr(label))
        .placeholder(tr(label))
        .disabled(pending(s))
        .on_edit(|s: &mut State| &mut s.market.purchase.input)
        .build(k)
        .key("market-action-text")
}

fn trigger(
    s: &State,
    k: &Kit,
    key: impl rune::memo::IntoMemoKey,
    label: String,
    press: impl Fn(&mut State) + 'static,
) -> El {
    small_button(key, label, k, press).disabled(!available(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::market::tests::tap;
    use rune::{Env, Runtime};

    fn request(operation: Operation) -> Purchase {
        Purchase {
            session: 12,
            generation: 1,
            operation,
        }
    }

    #[test]
    fn market_purchase_routes_use_the_existing_allowlist_and_only_explicit_install_access() {
        let cases = [
            (
                Operation::SignIn {
                    name: "Fixture".into(),
                },
                "/market/signin".to_owned(),
                json!({"name": "Fixture"}),
                15,
            ),
            (
                Operation::Buy {
                    listing: "one-two".into(),
                },
                "/market/do/listings/one-two/buy".to_owned(),
                json!({}),
                15,
            ),
            (
                Operation::Install {
                    license: "fixture".into(),
                    network: false,
                    engine: EngineChoice::Codex,
                },
                "/market/licenses/fixture/install".to_owned(),
                json!({"network": false, "provider": "codex"}),
                60,
            ),
            (
                Operation::Report {
                    listing: "fixture".into(),
                    text: "example".into(),
                },
                "/market/do/listings/fixture/report".to_owned(),
                json!({"text": "example"}),
                15,
            ),
            (
                Operation::Review {
                    listing: "fixture".into(),
                    good: true,
                    text: "tested".into(),
                },
                "/market/do/listings/fixture/review".to_owned(),
                json!({"good": true, "text": "tested"}),
                15,
            ),
        ];
        for (operation, path, body, seconds) in cases {
            assert_eq!(request(operation).request(), Ok((path, body, seconds)));
        }
        assert!(
            request(Operation::Buy {
                listing: "abc/../../me".into()
            })
            .request()
            .is_err()
        );
        assert!(
            request(Operation::Report {
                listing: "fixture".into(),
                text: "界".repeat(2001)
            })
            .request()
            .is_err()
        );
    }

    #[test]
    fn market_purchase_needs_confirmation_and_unknown_reply_refreshes_without_resubmitting() {
        let mut s = State {
            fixture: true,
            ready: true,
            backend_session: Some(12),
            ..State::default()
        };
        s.market.begin(Some(12));
        s.market.account = json!({"licenses": []});
        s.market.account_sent = true;
        open(
            &mut s,
            Form::Buy {
                id: "fixture".into(),
                name: "Fixture".into(),
            },
        );
        assert!(s.actions.is_empty());
        close(&mut s);
        submit(&mut s);
        assert!(s.actions.is_empty());
        open(
            &mut s,
            Form::Buy {
                id: "fixture".into(),
                name: "Fixture".into(),
            },
        );
        submit(&mut s);
        submit(&mut s);
        let [Action::MarketPurchase(purchase)] = s.actions.as_slice() else {
            panic!("expected exactly one purchase from confirmation");
        };
        let purchase = purchase.clone();
        s.actions.clear();
        assert!(receive(&mut s, &purchase, Err("unknown result".into())));
        assert!(!pending(&s));
        assert!(s.market.account.is_null());
        assert!(!s.market.account_sent);
        assert_eq!(s.market.purchase.error.as_deref(), Some("unknown result"));
        submit(&mut s);
        assert!(s.actions.is_empty());
    }

    #[test]
    fn market_purchase_confirmation_loads_the_license_before_offering_safe_install() {
        let state = State {
            fixture: true,
            ready: true,
            backend_session: Some(12),
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            crate::view::view,
            (1180.0, 800.0),
            Env::new(false, 1.0),
        );
        for _ in 0..4 {
            rt.frame(0.0);
        }
        rt.update(|s, _| super::sheet::open(s, super::sheet::ASSISTANTS));
        rt.update(|s, _| {
            s.market.begin(Some(12));
            s.market.connected = Some(true);
            s.market.account = json!({"account": {"name": "Fixture"}, "licenses": []});
            s.market.select("listing");
            s.market.listing = json!({"id": "listing", "name": "Fixture"});
        });
        rt.frame(0.0);
        tap(&mut rt, "market-buy");
        assert!(rt.find("market-action-form").is_some());
        assert!(rt.state.actions.is_empty());
        tap(&mut rt, "market-action-submit");
        let [Action::MarketPurchase(purchase)] = rt.state.actions.as_slice() else {
            panic!("expected a single market operation");
        };
        let purchase = purchase.clone();
        rt.update(|s, _| {
            s.actions.clear();
            assert!(receive(s, &purchase, Ok(json!({"license": "license"}))));
            assert!(!after_account(s));
            s.market.account = json!({
                "account": {"name": "Fixture"},
                "licenses": [{"id":"license","name":"Fixture","manifest":{"requests":{"provider":"codex","network":true}}}]
            });
            assert!(after_account(s));
        });
        rt.frame(0.0);
        assert!(rt.find("market-network").is_some());
        assert!(!rt.state.market.purchase.network);
        assert!(rt.state.market.purchase.engine == EngineChoice::Codex);
        assert!(rt.state.actions.is_empty());
        tap(&mut rt, "market-action-cancel");
        assert!(rt.find("market-owned").is_some());
        assert!(rt.state.actions.is_empty());
    }

    #[test]
    fn free_acquire_form_renders_expected_labels_and_copy() {
        let mut s = State {
            fixture: true,
            ready: true,
            backend_session: Some(12),
            ..State::default()
        };
        s.market.begin(Some(12));
        s.market.connected = Some(true);
        open(
            &mut s,
            Form::Buy {
                id: "lst-1".into(),
                name: "Bot A".into(),
            },
        );
        let mut rt = Runtime::new(
            s,
            |s, _| {
                let sheet = form(s, &crate::theme::kit(false)).unwrap();
                col().w_full().child(sheet.body).child(sheet.foot)
            },
            (600.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let has_text = |exact: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(exact))
        };
        assert!(has_text("Bot A"));
        assert!(has_text("免费获取"));
        assert!(has_text("副本，仅限自用，免费获取"));
        assert!(rt.find("market-action-submit").is_some());
    }
}
