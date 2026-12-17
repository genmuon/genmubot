//! Vendor settings on the machine that actually runs the CLI. A node's provider catalogue
//! persists with its API keys in the existing private store, independently of its workbench DB.
use super::*;
use crate::hooks::RemoteTarget;

pub(super) const SCOPED_VENDOR_ONLY: &str = "个人主服务器上的团队 Bot 只支持 Codex 预设供应商";
pub(super) const CHANGED_ADDRESS: &str = "供应商地址已改变，请检查后重新同步";
/// Never shown: only a copy the primary refreshes by itself is refused this way.
const OWN_COPY: &str = "这台电脑上的供应商已经改变";

#[derive(Clone)]
pub struct NodeContext(pub RemoteTarget);

impl NodeContext {
    fn save<T>(&self, a: &App, apply: impl FnOnce() -> Result<T, ApiError>) -> Result<T, ApiError> {
        a.hooks
            .lifecycle()
            .with_current_target(a, &self.0, || {
                if a.hooks.policy().account(a).as_deref() != Some(self.0.owner.as_str()) {
                    return Err(expired());
                }
                apply()
            })
            .ok_or_else(expired)?
    }
}

fn expired() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "主服务器会话已结束".into())
}

fn prefix(target: &RemoteTarget) -> String {
    format!("node-vendor:{}:", target.provider_scope())
}

fn slot(target: &RemoteTarget, id: &str) -> String {
    format!("{}{id}", prefix(target))
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    pub computer: String,
    pub vendors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

impl SyncRequest {
    pub fn checked(&self) -> Result<(), ApiError> {
        if !valid_id(&self.computer)
            || self.vendors.is_empty()
            || self.vendors.len() > PRESETS.len()
            || !self.vendors.iter().all(|id| valid_id(id))
            || self.vendors.iter().collect::<BTreeSet<_>>().len() != self.vendors.len()
            || self.api_key.as_deref().is_some_and(|key| {
                self.vendors.len() != 1
                    || key.trim().is_empty()
                    || valid_vendor_key(&self.vendors[0], key, false).is_err()
            })
        {
            return Err(bad("模型设置无效"));
        }
        Ok(())
    }
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SyncVendor {
    pub id: String,
    pub name: String,
    pub engine: String,
    pub base_url: String,
    pub api_key: String,
    pub models: Vec<Value>,
    /// A digest of the primary's vendor as it was copied ([`fingerprint`]), kept beside the
    /// copy: one that differs from the primary's now is an old copy. A vendor this computer
    /// saved for itself has none, so nothing ever calls it old or replaces it unasked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced: Option<String>,
    /// Sent with a copy nobody asked for just now: the digest the copy here must still have.
    /// Not kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
struct NodeVendor {
    vendor: SyncVendor,
    error: Option<String>,
    choices: ProviderChoices,
}

impl NodeVendor {
    fn read(entry: &credentials::Entry) -> Option<Self> {
        let mut node: Self = serde_json::from_str(entry.fields.get("vendor")?).ok()?;
        // An installed preset owns its engine. Node copies live outside the workbench migrations.
        if let Some(preset) = PRESETS.iter().find(|p| {
            p.id == node.vendor.id
                && p.regions
                    .iter()
                    .any(|(url, _)| *url == node.vendor.base_url)
        }) {
            if node.vendor.engine != preset.engine {
                node.vendor.engine = preset.engine.to_owned();
            }
        }
        node.vendor.models = normalize_vendor_models(&node.vendor.id, node.vendor.models);
        Some(node)
    }

    fn put(&self, entry: &mut credentials::Entry) -> Result<(), String> {
        entry.fields.insert(
            "vendor".into(),
            serde_json::to_string(self).map_err(|_| "没能保存")?,
        );
        Ok(())
    }

    fn models(&self, listed: &[Value]) -> Value {
        let v = &self.vendor;
        let efforts = self
            .choices
            .efforts
            .as_ref()
            .map(|levels| levels.iter().map(|level| json!(level)).collect());
        vendor_models(
            &v.id,
            &v.engine,
            listed,
            efforts.as_ref(),
            self.choices.fast,
        )
    }

    fn row(&self) -> Value {
        let v = &self.vendor;
        let mut row = self.models(&v.models);
        row["name"] = json!(v.name);
        row["base_url"] = json!(v.base_url);
        row["has_key"] = json!(!v.api_key.is_empty());
        row["key_optional"] = json!(v.api_key.is_empty() && key_optional(&v.id, &v.base_url));
        row["error"] = json!(self.error);
        if let Some(synced) = &v.synced {
            row["synced"] = json!(synced);
        }
        add_choices(&mut row, Some(&json!(self.choices)));
        row
    }

    // Only the primary consumes this part of a successful save or copy.
    // Neither credentials nor the previous catalogue travel back with it.
    fn note_changes(&self, next: &SyncVendor, reply: &mut Value) {
        let v = &self.vendor;
        if v.id != next.id || v.base_url != next.base_url || next.models.is_empty() {
            return;
        }
        if v.engine != next.engine {
            reply["changes"][&v.id]["rebind"] = json!(true);
        }
        let choices = json!(self.choices);
        if let Some(old) = preferred_vendor_model(&v.models, Some(&choices), false)
            .filter(|old| retired_default(old, &next.models, &choices))
            .filter(|old| next.api_key.is_empty() || !old.contains(&next.api_key))
        {
            reply["changes"][&v.id]["old"] = json!(old);
            reply["changes"][&v.id]["next"] =
                json!(preferred_vendor_model(&next.models, Some(&choices), false));
        }
    }
}

fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "找不到这个供应商".into())
}

/// A team sharing a personal server can use the existing Codex presets. Custom URLs would
/// allow its remote workbench to send requests to services reachable only from the personal host.
pub(super) fn scoped_preset(id: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|preset| preset.id == id && preset.engine == "codex" && !is_local_vendor(preset.id))
}

fn scoped_vendor(vendor: &SyncVendor) -> bool {
    vendor.engine == "codex"
        && scoped_preset(&vendor.id).is_some_and(|preset| {
            preset
                .regions
                .iter()
                .any(|(base, _)| *base == vendor.base_url)
        })
}

pub(super) fn rows(a: &App, node: &NodeContext) -> Vec<Value> {
    let prefix = prefix(&node.0);
    let store = &a.node_providers;
    store
        .ids(&prefix)
        .into_iter()
        .filter_map(|slot| {
            store
                .with_entry(&slot, |entry| entry.and_then(NodeVendor::read))
                .filter(|node| a.desktop_primary.is_none() || scoped_vendor(&node.vendor))
                .map(|vendor| vendor.row())
        })
        .collect()
}

fn identity(id: &str, form: &VendorForm) -> Result<(String, String, String), ApiError> {
    if id == OPENCODE_CONSOLE || is_local_vendor(id) || !valid_id(id) {
        return Err(missing());
    }
    if let Some(preset) = PRESETS.iter().find(|p| p.id == id) {
        return Ok((
            preset.name.into(),
            preset.engine.into(),
            preset.regions[0].0.into(),
        ));
    }
    form.custom(&[crate::port()])
}

pub(super) async fn save(a: &App, node: &NodeContext, id: String, form: VendorForm) -> ApiResult {
    discover(a, node, id, form, None).await
}

async fn discover(
    a: &App,
    node: &NodeContext,
    id: String,
    form: VendorForm,
    refreshing: Option<&str>,
) -> ApiResult {
    if a.desktop_primary.is_some() && scoped_preset(&id).is_none() {
        return Err(bad(SCOPED_VENDOR_ONLY));
    }
    let (name, mut engine, mut base_url) = identity(&id, &form)?;
    let slot = slot(&node.0, &id);
    let old = a.node_providers.get(&slot);
    let previous = old.as_ref().and_then(NodeVendor::read);
    // Checking an existing copy must not detach it from its primary.
    let synced = if let Some(model) = refreshing {
        let saved = previous.as_ref().ok_or_else(missing)?;
        if !google_transition(model, &json!(saved.choices)) {
            return Ok(Json(Value::Null));
        }
        saved.vendor.synced.clone()
    } else {
        None
    };
    let key = form.api_key.trim();
    valid_vendor_key(&id, key, false)?;
    let preset = PRESETS.iter().find(|p| p.id == id);
    if preset.is_none() {
        if let Some(old) = &previous {
            let same = VendorForm::reuse_target(
                &mut engine,
                &base_url,
                &old.vendor.engine,
                &old.vendor.base_url,
            );
            if key.is_empty() && !old.vendor.api_key.is_empty() && !same {
                return Err(bad("更换供应商地址时请重新输入 API Key"));
            }
        }
    }
    let api_key = if key.is_empty() {
        previous
            .as_ref()
            .map(|v| v.vendor.api_key.clone())
            .unwrap_or_default()
    } else {
        key.to_owned()
    };
    valid_vendor_key(&id, &api_key, false)?;
    if api_key.is_empty() && !key_optional(&id, &base_url) {
        return Err(bad("API Key 无效"));
    }
    let discovered = match preset {
        Some(preset) => {
            let (region, listed) = find_region(preset, &api_key).await;
            base_url = region.to_owned();
            listed.and_then(|models| checked_models(models, &api_key))
        }
        None => form.discover_custom(&mut engine, &base_url, &api_key).await,
    };
    let (models, error) = match discovered {
        Ok(models) => (models, None),
        Err(error) => {
            let unchanged = previous.as_ref().filter(|v| {
                v.vendor.engine == engine
                    && (preset.is_some() || v.vendor.base_url == base_url)
                    && v.vendor.api_key == api_key
            });
            if engine.is_empty()
                || (unchanged.is_none() && (previous.is_some() || error == KEY_REJECTED))
            {
                return Err(conflict(&error));
            }
            let models = unchanged
                .map(|v| {
                    base_url = v.vendor.base_url.clone();
                    v.vendor.models.clone()
                })
                .unwrap_or_default();
            (models, Some(error))
        }
    };
    let updated = SyncVendor {
        id,
        name,
        engine,
        base_url,
        api_key,
        models,
        synced,
        replaces: None,
    };
    let mut reply = Value::Null;
    if let Some(old) = previous.as_ref().filter(|_| error.is_none()) {
        old.note_changes(&updated, &mut reply);
    }
    let vendor = NodeVendor {
        vendor: updated,
        error,
        choices: previous.map(|old| old.choices).unwrap_or_default(),
    };
    node.save(a, || {
        a.node_providers
            .update_entries(&slot, |entries| {
                // A concurrent edit or copy must not be undone by discovery returning late.
                if entries.get(&slot).map(|entry| &entry.fields)
                    != old.as_ref().map(|entry| &entry.fields)
                {
                    return Err("模型设置已经改变，请重新读取".into());
                }
                vendor.put(entries.entry(slot.clone()).or_default())?;
                Ok(true)
            })
            .map_err(bad)?;
        if vendor.vendor.id == GOOGLE {
            a.probes.bump_vendor_version(&slot);
        }
        let mut row = vendor.row();
        if let Some(changes) = reply.get_mut("changes") {
            row["changes"] = changes.take();
        }
        Ok(Json(row))
    })
}

pub(super) fn delete(a: &App, node: &NodeContext, id: &str) -> ApiResult {
    if !valid_id(id) {
        return Err(missing());
    }
    node.save(a, || {
        // A retry must be able to confirm the same deletion if its reply was lost.
        a.node_providers
            .remove(&[&slot(&node.0, id)])
            .map_err(bad)?;
        Ok(Json(json!({"id":id,"deleted":true})))
    })
}

pub(super) fn choices(
    a: &App,
    node: &NodeContext,
    id: &str,
    choices: ProviderChoices,
) -> ApiResult {
    if a.desktop_primary.is_some() && scoped_preset(id).is_none() {
        return Err(missing());
    }
    validate_choices(id, &choices)?;
    node.save(a, || {
        let changed = a
            .node_providers
            .update_existing(&slot(&node.0, id), |entry| {
                let Some(mut vendor) = NodeVendor::read(entry) else {
                    return Ok(false);
                };
                vendor.choices = choices;
                vendor.put(entry)?;
                Ok(true)
            })
            .map_err(bad)?;
        if !changed {
            return Err(missing());
        }
        Ok(Json(json!({"id":id})))
    })
}

/// Only the in-process, authenticated ask router installs copied credentials.
pub async fn import(
    State(a): State<App>,
    axum::Extension(node): axum::Extension<NodeContext>,
    Json(vendors): Json<Vec<SyncVendor>>,
) -> ApiResult {
    let store = &a.node_providers;
    let copied = vendors.len();
    if copied == 0 || copied > PRESETS.len() {
        return Err(bad("模型设置无效"));
    }
    for v in &vendors {
        valid_vendor_key(&v.id, &v.api_key, false)?;
        let digest = |d: &String| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit());
        if v.api_key.is_empty()
            || v.models.len() > MAX_VENDOR_MODELS
            || !valid_id(&v.id)
            || !v.synced.iter().chain(&v.replaces).all(digest)
        {
            return Err(bad("模型设置无效"));
        }
        let form = VendorForm {
            name: v.name.clone(),
            engine: v.engine.clone(),
            base_url: v.base_url.clone(),
            api_key: String::new(),
        };
        let (_, engine, base) = identity(&v.id, &form)?;
        let allowed = PRESETS
            .iter()
            .find(|p| p.id == v.id)
            .map_or(base == v.base_url, |preset| {
                preset.regions.iter().any(|(base, _)| *base == v.base_url)
            });
        if a.desktop_primary.is_some() && scoped_preset(&v.id).is_none() {
            return Err(bad(SCOPED_VENDOR_ONLY));
        }
        if v.name.trim().is_empty() || engine.is_empty() || v.engine != engine || !allowed {
            return Err(bad("无效的供应商地址"));
        }
    }
    node.save(&a, || {
        let mut reply = json!({"copied":copied});
        store
            .update_entries("", |entries| {
                for mut vendor in vendors {
                    remove_secret_models(&mut vendor.models, &vendor.api_key);
                    let entry = entries.entry(slot(&node.0, &vendor.id)).or_default();
                    let prior = NodeVendor::read(entry);
                    if vendor.replaces.take().is_some_and(|seen| {
                        prior.as_ref().and_then(|p| p.vendor.synced.as_ref()) != Some(&seen)
                    }) {
                        return Err(OWN_COPY.into());
                    }
                    if !PRESETS.iter().any(|p| p.id == vendor.id)
                        && prior.as_ref().is_some_and(|p| {
                            p.vendor.base_url != vendor.base_url || p.vendor.engine != vendor.engine
                        })
                    {
                        return Err(CHANGED_ADDRESS.into());
                    }
                    if let Some(previous) = &prior {
                        previous.note_changes(&vendor, &mut reply);
                    }
                    NodeVendor {
                        vendor,
                        error: None,
                        choices: prior.map(|p| p.choices).unwrap_or_default(),
                    }
                    .put(entry)?;
                }
                Ok(true)
            })
            .map_err(|error| {
                if error == CHANGED_ADDRESS || error == OWN_COPY {
                    conflict(&error)
                } else {
                    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "没能保存".into())
                }
            })?;
        Ok(Json(reply))
    })
}

/// `GET /api/providers/node-keys`: which vendors here are copies of the primary's, each with the
/// digest it came with. Never a key.
pub async fn synced(
    State(a): State<App>,
    axum::Extension(node): axum::Extension<NodeContext>,
) -> Json<Value> {
    let store = &a.node_providers;
    let held: BTreeMap<String, String> = store
        .ids(&prefix(&node.0))
        .into_iter()
        .filter_map(|slot| {
            let vendor = store.with_entry(&slot, |entry| entry.and_then(NodeVendor::read))?;
            Some((vendor.vendor.id, vendor.vendor.synced?))
        })
        .collect();
    Json(json!(held))
}

/// What a copy of this vendor made now would hold, as a digest. The key goes in as it is stored.
// Known limit: a secret changed behind an `op://` reference is not seen; digest the resolved key
// (and pay a 1Password read per listing) if that ever matters.
fn fingerprint(vendor: &SyncVendor) -> String {
    use sha2::{Digest, Sha256};
    let copied = json!([
        vendor.name,
        vendor.engine,
        vendor.base_url,
        vendor.api_key,
        vendor.models
    ]);
    format!("{:x}", Sha256::digest(copied.to_string()))
}

pub fn sync_candidates(a: &App, ids: &[String]) -> Result<Vec<SyncVendor>, ApiError> {
    let c = a.db();
    ids.iter()
        .map(|id| {
            let (name, engine, base_url, models, error) = c
                .query_row(
                    "SELECT name,engine,base_url,models,error FROM model_vendors WHERE id=?1",
                    [id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, Option<String>>(4)?,
                        ))
                    },
                )
                .optional()?
                .ok_or_else(missing)?;
            if let Some(reason) = error {
                return Err(conflict(&reason));
            }
            let api_key = stored_key(a, id).ok_or_else(|| bad("API Key 无效"))?;
            let models =
                normalize_vendor_models(id, serde_json::from_str(&models).unwrap_or_default());
            let mut vendor = SyncVendor {
                id: id.clone(),
                name,
                engine,
                base_url,
                api_key,
                models,
                synced: None,
                replaces: None,
            };
            vendor.synced = Some(fingerprint(&vendor));
            Ok(vendor)
        })
        .collect()
}

/// Resolve a real turn after the synchronous permission check. Older desktop
/// copies have their own key and catalogue, independent of local Bots.
pub async fn node_turn(
    a: &App,
    target: &RemoteTarget,
    engine: &str,
    choice: &mut bot_config::ModelChoice,
) -> Result<runner::Vendor, String> {
    let vendor = node_launch(a, target, engine, choice)?;
    let Some(model) = choice.model.as_deref() else {
        return Ok(vendor);
    };
    if vendor.id != GOOGLE
        || !google_transition(model, &Value::Null)
        || a.probes.vendor_version(&slot(target, GOOGLE)) != 0
    {
        return Ok(vendor);
    }
    let node = NodeContext(target.clone());
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        discover(a, &node, GOOGLE.into(), VendorForm::default(), Some(model)),
    )
    .await;
    node_launch(a, target, engine, choice)
}

pub fn node_launch(
    a: &App,
    target: &RemoteTarget,
    engine: &str,
    choice: &mut bot_config::ModelChoice,
) -> Result<runner::Vendor, String> {
    let id = choice
        .vendor
        .as_deref()
        .ok_or("模型供应商不可用，请重新选择")?;
    let slot = slot(target, id);
    let saved = a
        .node_providers
        .with_entry(&slot, |entry| entry.and_then(NodeVendor::read))
        .filter(|node| {
            node.vendor.engine == engine
                && valid_vendor_key(&node.vendor.id, &node.vendor.api_key, false).is_ok()
                && (!node.vendor.api_key.is_empty() || key_optional(id, &node.vendor.base_url))
                && (a.desktop_primary.is_none()
                    || (!node.vendor.api_key.is_empty() && scoped_vendor(&node.vendor)))
        })
        .ok_or("该节点尚未配置这个供应商的 API Key")?;
    // Read the model and its controls from the same node copy as the key.
    // This computer may also run a personal service with an unrelated catalogue.
    if choice.model.is_none() || (id == GOOGLE && saved.error.is_none()) {
        let choices = json!(saved.choices);
        if choice
            .model
            .as_deref()
            .is_none_or(|id| google_removed(id, &saved.vendor.models, &choices))
        {
            choice.model = preferred_vendor_model(&saved.vendor.models, Some(&choices), true);
        }
    }
    if engine == "gemini" && choice.model.is_none() {
        return Err(GEMINI_SOURCE_REQUIRED.into());
    }
    if choice.effort.is_some() || choice.speed.is_some() {
        if let Some((entry, _)) =
            catalogue_entry(&saved.vendor.models, choice.model.as_deref(), false)
        {
            let row = saved.models(std::slice::from_ref(entry));
            fit_model(&row["models"][0], choice);
        }
    }
    let vendor = saved.vendor;
    let protocols = match choice.model.as_deref() {
        Some(model) if vendors::shared_api(&vendor.id, engine, &vendor.base_url) => {
            vendors::relay_protocols(engine, model, &vendor.models)
        }
        _ => Vec::new(),
    };
    Ok(runner::Vendor {
        protocols,
        id: vendor.id,
        name: vendor.name,
        base_url: vendor.base_url,
        key: vendor.api_key,
        company: false,
        version: 0,
    })
}

#[test]
fn a_node_save_only_moves_its_own_verified_default() {
    let (a, _dir) = crate::tests::with_bot();
    a.db().execute_batch(
        "CREATE TABLE IF NOT EXISTS bot_computers(bot_id TEXT PRIMARY KEY,computer TEXT NOT NULL);
         INSERT INTO bots(id,name,provider,project) VALUES ('away','Away','codex','away');
         INSERT INTO bot_computers VALUES('away','desktop');
         INSERT OR REPLACE INTO bot_metadata(bot_id,vendor,model) VALUES
           ('b','mine','old'),('away','mine','old');
         INSERT INTO bot_threads(id,bot_id) VALUES ('tab','away');
         INSERT INTO thread_models(thread_id,provider,vendor,model) VALUES ('tab','codex','mine','old');"
    ).unwrap();
    let mut before: NodeVendor = serde_json::from_value(json!({
        "vendor":{"id":"mine","name":"Source","engine":"codex","base_url":"https://example.test/v1",
                  "api_key":"first-key","models":[{"id":"old"}]},"choices":{}
    }))
    .unwrap();
    let mut next: SyncVendor = serde_json::from_value(json!({
        "id":"mine","name":"Source","engine":"claude","base_url":"https://another.test/v1",
        "api_key":"next-key","models":[{"id":"new"}]
    }))
    .unwrap();
    let mut reply = Value::Null;
    before.note_changes(&next, &mut reply);
    assert!(reply.is_null());
    next.base_url.clone_from(&before.vendor.base_url);
    before.note_changes(&next, &mut reply);
    let change = &reply["changes"]["mine"];
    assert_eq!(change, &json!({"rebind":true,"old":"old","next":"new"}));
    apply_node_changes(&a, "desktop", "mine", "claude", &next.models, change).unwrap();
    let c = a.db();
    assert_eq!(
        bot_config::model_choice(&c, "b").model.as_deref(),
        Some("old")
    );
    assert_eq!(
        bot_config::model_choice(&c, "away").model.as_deref(),
        Some("new")
    );
    assert_eq!(
        c.query_row(
            "SELECT provider,model FROM thread_models WHERE thread_id='tab'",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        )
        .unwrap(),
        ("claude".into(), "new".into())
    );
    next.engine.clone_from(&before.vendor.engine);
    before.choices.added = vec!["old".into()];
    let mut manual = Value::Null;
    before.note_changes(&next, &mut manual);
    assert!(manual.is_null());
}

#[test]
fn api_node_defaults_stay_with_the_selected_source() {
    let (a, _dir) = crate::tests::with_bot();
    let target = RemoteTarget::new(
        uuid::Uuid::nil(),
        "owner".into(),
        String::new(),
        true,
        true,
        false,
        "fixture".into(),
        std::sync::Arc::new(()),
    );
    a.node_providers
        .update(&slot(&target, GOOGLE), |entry| {
            entry.fields.insert(
                "vendor".into(),
                json!({
                    "vendor":{"id":GOOGLE,"base_url":crate::gemini_bridge::DEFAULT_GOOGLE_BASE_URL,
                        "name":"Google","engine":"opencode","api_key":"test-key",
                        "models":[{"id":"gemini-first"},{"id":"gemini-second"}]},
                    "choices":{"hidden":["gemini-first"],"preferred":"gemini-retired"}
                })
                .to_string(),
            );
        })
        .unwrap();
    let select = |id: &str| bot_config::ModelChoice {
        vendor: Some(id.into()),
        ..Default::default()
    };
    let mut choice = select(GOOGLE);
    choice.speed = Some("priority".into());
    choice.effort = Some("unsupported".into());
    let vendor = node_launch(&a, &target, "gemini", &mut choice).unwrap();
    assert_eq!(vendor.id, GOOGLE);
    assert_eq!(choice.model.as_deref(), Some("gemini-second"));
    assert!(choice.effort.is_none() && choice.speed.is_none());
    choice.model = Some("gemini-2.5-flash-lite".into());
    node_launch(&a, &target, "gemini", &mut choice).unwrap();
    assert_eq!(choice.model.as_deref(), Some("gemini-second"));
    assert!(node_launch(&a, &target, "gemini", &mut select(VERTEX)).is_err());
    assert!(node_launch(&a, &target, "opencode", &mut select(GOOGLE)).is_err());
    for (base, local) in [
        ("http://127.0.0.2/v1", true),
        ("https://relay.example/v1", false),
    ] {
        a.node_providers
            .update(&slot(&target, "loop"), |entry| {
                entry.fields.insert(
                    "vendor".into(),
                    json!({
                        "vendor":{"id":"loop","name":"Local","engine":"codex","base_url":base,
                            "api_key":"","models":[{"id":"example"}]}, "choices":{}
                    })
                    .to_string(),
                );
            })
            .unwrap();
        assert_eq!(
            node_launch(&a, &target, "codex", &mut select("loop")).is_ok(),
            local
        );
    }
    a.node_providers
        .update(&slot(&target, "relay"), |entry| {
            entry.fields.insert(
                "vendor".into(),
                json!({
                    "vendor":{"id":"relay","name":"Relay","engine":"claude",
                        "base_url":"https://models.example/v1","api_key":"fixture-key",
                        "models":[{"id":"alias","supported_endpoint_types":["openai-response"]},{"id":"other"}]},
                    "choices":{}
                })
                .to_string(),
            );
        })
        .unwrap();
    let mut choice = select("relay");
    for model in ["alias", "other", "alias"] {
        choice.model = Some(model.into());
        let vendor = node_launch(&a, &target, "claude", &mut choice).unwrap();
        assert_eq!(
            vendor.protocols.first().copied(),
            Some(if model == "alias" {
                crate::api_bridge::Protocol::Responses
            } else {
                crate::api_bridge::Protocol::Anthropic
            })
        );
    }
    for preset in PRESETS.iter().filter(|p| !is_local_vendor(p.id)) {
        a.node_providers
            .update(&slot(&target, preset.id), |entry| {
                entry.fields.insert("vendor".into(), json!({
                "vendor":{"id":preset.id,"name":preset.name,"engine":preset.engine,
                "base_url":preset.regions[0].0,"api_key":"fixture-key","models":[{"id":"current"}]},
                "choices":{"preferred":"retired"}
            }).to_string());
            })
            .unwrap();
        let mut selected = select(preset.id);
        node_launch(&a, &target, preset.engine, &mut selected).unwrap();
        assert_eq!(selected.model.as_deref(), Some("current"), "{}", preset.id);
    }
}

#[test]
fn node_presets_use_the_current_engine_without_overriding_custom_endpoints() {
    let preset = PRESETS.iter().find(|p| p.id == GOOGLE).unwrap();
    let read = |id: &str, url: &str| {
        let mut entry = credentials::Entry::default();
        entry.fields.insert("vendor".into(), json!({
            "vendor": { "id":id,"name":"Example","base_url":url,"engine":"opencode","api_key":"","models":[] },
            "choices": {}
        }).to_string());
        NodeVendor::read(&entry).unwrap().vendor.engine
    };
    assert_eq!(read(GOOGLE, preset.regions[0].0), preset.engine);
    assert_eq!(read(GOOGLE, "https://custom.example"), "opencode");
    assert_eq!(read("custom", preset.regions[0].0), "opencode");
}
