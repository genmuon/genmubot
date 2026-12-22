//! Typed vault items. Lists carry only display metadata; the payload is authenticated at rest.
use crate::{
    bad,
    vault_templates::{self, Template},
    ApiError, ApiResult, App,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse as _, Response},
    routing::{get, put},
    Json, Router,
};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN},
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path as FsPath, PathBuf},
};
use uuid::Uuid;

pub const VALUE_LIMIT: usize = 64 * 1024;
pub const BODY_LIMIT: usize = VALUE_LIMIT * 6 + 4096;
const ROUTE: &str = "/api/vault";
const PERSONAL_DOMAIN: &str = "personal-vault";

pub fn personal_path(data: &FsPath) -> PathBuf {
    data.join("vault-items")
}

#[derive(Clone, Copy, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Key,
    Login,
    Card,
    Contact,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub host_key: String,
    // Read old vaults without granting a remote shell based on a publish script.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub shell: bool,
    // Omission on edit keeps an existing target's policy. False explicitly clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production: Option<bool>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SshDeployment {
    pub name: String,
    pub target: SshTarget,
}

#[cfg(unix)]
impl SshDeployment {
    pub fn same_connection(&self, other: &Self) -> bool {
        self.name == other.name
            && self.target.host == other.target.host
            && self.target.port == other.target.port
            && self.target.user == other.target.user
            && self.target.host_key == other.target.host_key
            && self.target.shell == other.target.shell
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SshAccess {
    pub read: bool,
    pub upload: bool,
    pub command: bool,
}

impl SshAccess {
    #[cfg(unix)]
    pub fn any(self) -> bool {
        self.read || self.upload || self.command
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
struct SshGrant {
    id: Uuid,
    access: SshAccess,
}

/// The target identity changes when its connection changes. Each Bot receives its own
/// approval identity so revocation followed by a grant cannot revive an old approval.
type SshAccessByTarget = BTreeMap<Uuid, BTreeMap<String, SshGrant>>;

#[cfg(unix)]
pub struct SshKeyTarget<'a> {
    #[doc(hidden)]
    pub key_id: &'a str,
    pub key_title: &'a str,
    pub id: Uuid,
    pub deployment: &'a SshDeployment,
    pub secret: &'a str,
    pub grant: Option<(Uuid, SshAccess)>,
}

pub fn is_false(value: &bool) -> bool {
    !*value
}

fn provided_deployments<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<SshDeployment>>, D::Error> {
    Vec::deserialize(deserializer).map(Some)
}

type Fields = BTreeMap<String, String>;

// Free fields belong to the same encrypted file as the built-in ones.
fn valid_extras(template: Template, fields: &Fields) -> bool {
    let extras: Vec<_> = fields
        .keys()
        .filter(|key| !template.fields().iter().any(|(name, _)| *key == name))
        .cloned()
        .collect();
    if extras.is_empty() {
        return template != Template::Custom;
    }
    template != Template::Apple
        && vault_templates::valid_field_names(&extras)
        && extras.iter().all(|key| {
            !template
                .fields()
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(key))
        })
}

// Keep the encrypted item schema readable by older servers. Only explicitly
// tagged keys are templates, even if an ordinary secret happens to be JSON.
fn decode_template(value: &str) -> Option<(Template, Fields)> {
    if !value.starts_with("{\"_genmubot\":") {
        return None;
    }
    let mut fields: Fields = serde_json::from_str(value).ok()?;
    let template = Template::read(&fields.remove("_genmubot")?)?;
    if fields.remove("protocol").as_deref() != template.protocol()
        || !valid_extras(template, &fields)
        || template
            .fields()
            .iter()
            .any(|(key, _)| !template.optional(key) && !fields.contains_key(*key))
    {
        return None;
    }
    Some((template, fields))
}

/// Match complete credentials, multiline key bodies and individual secrets
/// that a command might extract from a structured credentials file.
pub fn vault_tokens<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    fn add(tokens: &mut Vec<String>, value: &str) {
        if value.trim().is_empty() {
            return;
        }
        if value.contains('\n') {
            tokens.extend(
                value
                    .lines()
                    .map(str::trim)
                    .filter(|line| {
                        !line.is_empty()
                            && !line.starts_with("-----BEGIN ")
                            && !line.starts_with("-----END ")
                    })
                    .map(str::to_owned),
            );
        }
        tokens.push(value.to_owned());
    }
    let mut tokens = Vec::new();
    for value in values {
        add(&mut tokens, value);
        if value.starts_with('{') {
            if let Ok(fields) = serde_json::from_str::<Fields>(value) {
                // Only mail files carry a protocol identifying their public
                // connection settings. Custom fields remain private by default.
                let mail = fields.get("protocol").and_then(|protocol| {
                    Template::ALL
                        .into_iter()
                        .find(|t| t.protocol() == Some(protocol.as_str()))
                });
                for (key, field) in fields {
                    let public_setting = mail.is_some_and(|t| {
                        t.fields().iter().any(|(name, _)| *name == key) && !t.sensitive(&key)
                    });
                    if key != "protocol" && key != "_genmubot" && !public_setting {
                        add(&mut tokens, &field);
                        if let Ok(encoded) = serde_json::to_string(&field) {
                            if let Some(escaped) =
                                encoded.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                            {
                                if escaped != field {
                                    add(&mut tokens, escaped);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    tokens
        .sort_unstable_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    tokens.dedup();
    tokens
}

fn scalar_key(template: Template, fields: &Fields) -> Option<&'static str> {
    if fields.len() != 1 {
        return None;
    }
    match template.fields() {
        [(key, _)] => Some(*key),
        _ if template == Template::Api => Some("api_key"),
        _ => None,
    }
}

/// A command receives the original scalar or a JSON credentials file, without vault metadata.
pub fn staged_value(value: &str) -> String {
    let Some((template, mut fields)) = decode_template(value) else {
        return value.to_owned();
    };
    if let Some(key) = scalar_key(template, &fields) {
        return fields.remove(key).unwrap_or_default();
    }
    if let Some(protocol) = template.protocol() {
        fields.insert("protocol".into(), protocol.into());
    }
    json!(fields).to_string()
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    kind: Kind,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    // Request-only patch. Persist the merged key in value.
    #[serde(skip_serializing)]
    template: Option<String>,
    #[serde(skip_serializing)]
    fields: Option<Fields>,
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    holder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expiry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    // An empty list keeps the key reserved for deployment. Omission preserves the
    // saved list when, for example, an administrator rotates the private key.
    #[serde(
        default,
        deserialize_with = "provided_deployments",
        skip_serializing_if = "Option::is_none"
    )]
    ssh: Option<Vec<SshDeployment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ssh_grants: BTreeMap<String, Uuid>,
    // Only existing saved entries can lack this field. They keep their previous Bot's access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh_access: Option<SshAccessByTarget>,
}

impl Item {
    pub fn parse(body: &[u8]) -> Result<Self, ApiError> {
        // A deserializer's error can include the input.
        let item: Self = serde_json::from_slice(body).map_err(|_| bad("保险箱项目格式无效"))?;
        if !item.ssh_grants.is_empty() || item.public_key.is_some() || item.ssh_access.is_some() {
            return Err(bad("保险箱项目格式无效"));
        }
        Ok(item)
    }

    pub fn parse_ordinary(body: &[u8]) -> Result<Self, ApiError> {
        let item = Self::parse(body)?;
        if item.ssh.is_some() {
            return Err(bad("保险箱项目格式无效"));
        }
        Ok(item)
    }

    #[cfg(unix)]
    pub fn parse_team_edit(body: &[u8]) -> Result<(Self, Option<Vec<SshDeployment>>), ApiError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Edit {
            ssh_before: Option<Vec<SshDeployment>>,
            #[serde(flatten)]
            item: Item,
        }
        let Edit { ssh_before, item } =
            serde_json::from_slice(body).map_err(|_| bad("保险箱项目格式无效"))?;
        if item.ssh.is_some() != ssh_before.is_some()
            || !item.ssh_grants.is_empty()
            || item.public_key.is_some()
            || item.ssh_access.is_some()
        {
            return Err(bad("保险箱项目格式无效"));
        }
        item.check_bot_template()?;
        Ok((item, ssh_before))
    }

    pub fn card_fields(title: &str, fields: Fields) -> Self {
        Self {
            template: Some(Template::Custom.id().into()),
            fields: Some(fields),
            value: None,
            ..Self::secret(title, "")
        }
    }

    pub fn secret(title: &str, value: &str) -> Self {
        Self {
            kind: Kind::Key,
            title: title.to_owned(),
            value: Some(value.to_owned()),
            template: None,
            fields: None,
            username: None,
            website: None,
            holder: None,
            expiry: None,
            email: None,
            phone: None,
            ssh: None,
            public_key: None,
            ssh_grants: BTreeMap::new(),
            ssh_access: None,
        }
    }

    #[cfg(unix)]
    pub fn reserve_private_deployment(&mut self) {
        if self
            .ordinary_secret()
            .is_some_and(|value| crate::chat_secrets::private_key(value.as_bytes()))
        {
            self.ssh = Some(Vec::new());
        }
    }

    #[cfg(unix)]
    pub fn deployment_key(title: &str, value: &str, targets: Vec<SshDeployment>) -> Self {
        Self {
            ssh: Some(targets),
            ..Self::secret(title, value)
        }
    }

    #[cfg(unix)]
    pub fn generated_deployment_key(title: &str, private: &str, public: String) -> Self {
        Self {
            public_key: Some(public),
            ..Self::deployment_key(title, private, Vec::new())
        }
    }

    fn check_bot_template(&self) -> Result<(), ApiError> {
        if self.fields.as_ref().is_some_and(|fields| {
            fields.contains_key("private_key")
                || fields
                    .values()
                    .any(|value| crate::chat_secrets::private_key(value.as_bytes()))
        }) {
            return Err(bad("保险箱项目格式无效"));
        }
        Ok(())
    }

    fn template_fields(&self) -> Option<(Template, Fields)> {
        decode_template(self.ordinary_secret()?)
    }

    fn merge_template(&mut self, saved: Option<&Self>) -> Result<(), ApiError> {
        let previous = saved.and_then(Self::template_fields);
        let (id, patch) = match (self.template.take(), self.fields.take()) {
            (None, None) if previous.is_none() && self.template_fields().is_none() => return Ok(()),
            (Some(id), Some(fields))
                if self.kind == Kind::Key && self.value.is_none() && self.ssh.is_none() =>
            {
                (id, fields)
            }
            _ => return Err(bad("保险箱项目格式无效")),
        };
        let template = Template::read(&id).ok_or_else(|| bad("保险箱项目格式无效"))?;
        let mut fields = match previous {
            Some((old, fields)) if old.id() == id => fields,
            None if saved.is_none() => Fields::new(),
            None if template == Template::Custom => {
                let old = saved
                    .and_then(Self::ordinary_secret)
                    .filter(|v| !crate::chat_secrets::private_key(v.as_bytes()))
                    .ok_or_else(|| bad("不能更改保险箱项目的类型"))?;
                if patch.get("value").is_some_and(|v| v.trim().is_empty()) {
                    return Err(bad("保险箱项目字段格式无效"));
                }
                Fields::from([("value".into(), old.into())])
            }
            _ => return Err(bad("不能更改保险箱项目的类型")),
        };
        // Continue following the address only when the login is still the default.
        if template.protocol().is_some()
            && patch.contains_key("address")
            && fields.get("user") == fields.get("address")
        {
            fields.remove("user");
        }
        for (key, value) in patch {
            let extra = !template.fields().iter().any(|(name, _)| key == *name);
            if (extra && !vault_templates::valid_field_name(&key))
                || value.contains('\0')
                || value.len() > VALUE_LIMIT
            {
                return Err(bad("保险箱项目字段格式无效"));
            }
            if value.trim().is_empty() {
                fields.remove(&key);
            } else if extra || template.sensitive(&key) {
                fields.insert(key, value);
            } else {
                fields.insert(key, value.trim().to_owned());
            }
        }
        if !valid_extras(template, &fields) {
            return Err(bad("保险箱项目字段格式无效"));
        }
        for &(key, _) in template.fields() {
            if key == "out_port" && !fields.contains_key("out_host") {
                fields.remove(key);
                continue;
            }
            if !fields.contains_key(key) {
                let default = if key == "user" {
                    fields.get("address").map_or("", String::as_str)
                } else {
                    template.default_value(key)
                };
                if default.is_empty() {
                    if template.optional(key) {
                        continue;
                    }
                    return Err(bad("请填写此类保险箱项目对应的字段"));
                }
                fields.insert(key.to_owned(), default.to_owned());
            }
            let value = &fields[key];
            if !vault_templates::valid(key, value) {
                return Err(bad("保险箱项目字段格式无效"));
            }
        }
        for (key, value) in &fields {
            let extra = !template.fields().iter().any(|(name, _)| key == name);
            if (extra || template.sensitive(key))
                && (self.title == *value || (value.len() >= 8 && self.title.contains(value)))
            {
                return Err(bad("请勿将私密字段填在项目名称里"));
            }
        }
        if let Some(protocol) = template.protocol() {
            fields.insert("protocol".into(), protocol.into());
        }
        // Preserve the marker at byte zero even for names sorting before "_".
        #[derive(Serialize)]
        struct Tagged {
            _genmubot: String,
            #[serde(flatten)]
            fields: Fields,
        }
        self.value = Some(
            serde_json::to_string(&Tagged {
                _genmubot: id,
                fields,
            })
            .map_err(|_| bad("保险箱项目格式无效"))?,
        );
        Ok(())
    }

    pub fn checked(mut self, saved: Option<&Self>) -> Result<Self, ApiError> {
        self.title = self.title.trim().to_owned();
        self.merge_template(saved)?;
        if let Some(saved) = saved {
            if saved.kind != self.kind {
                return Err(bad("不能更改保险箱项目的类型"));
            }
            if saved.public_key.is_some() && self.value.is_some() {
                return Err(bad("请生成新的 SSH 部署密钥来轮换"));
            }
            self.value = self.value.or_else(|| saved.value.clone());
            self.username = self.username.or_else(|| saved.username.clone());
            self.website = self.website.or_else(|| saved.website.clone());
            self.holder = self.holder.or_else(|| saved.holder.clone());
            self.expiry = self.expiry.or_else(|| saved.expiry.clone());
            self.email = self.email.or_else(|| saved.email.clone());
            self.phone = self.phone.or_else(|| saved.phone.clone());
            self.ssh = self.ssh.or_else(|| saved.ssh.clone());
            self.public_key = saved.public_key.clone();
        }
        if self.ssh.is_some() && self.kind != Kind::Key {
            return Err(bad("保险箱项目格式无效"));
        }
        // The SSH identity file writes each line with a newline.
        let credential_changed = self.ssh.is_some()
            && saved.is_some_and(|item| {
                let current = self.value.as_deref().unwrap_or_default();
                let previous = item.value.as_deref().unwrap_or_default();
                !current.lines().eq(previous.lines())
            });
        self.ssh_grants.clear();
        for deployment in self.ssh.iter_mut().flatten() {
            deployment.name = deployment.name.trim().to_owned();
            deployment.target.host_key = deployment.target.host_key.trim_end().to_owned();
            if deployment.name.is_empty()
                || deployment.name.chars().count() > 80
                || deployment.name.chars().any(char::is_control)
            {
                return Err(bad("SSH 部署目标需要有效的名称"));
            }
            let prior = saved.and_then(|item| {
                item.deployments()
                    .iter()
                    .find(|old| old.name == deployment.name)
            });
            deployment.target.production = deployment
                .target
                .production
                .or_else(|| prior.and_then(|old| old.target.production))
                .filter(|marked| *marked);
            // A production approval also covers the saved credential.
            let grant = saved
                .filter(|item| {
                    item.deployments().contains(deployment)
                        && (deployment.target.production != Some(true) || !credential_changed)
                })
                .and_then(|item| item.ssh_grants.get(&deployment.name))
                .copied()
                .unwrap_or_else(Uuid::new_v4);
            if self
                .ssh_grants
                .insert(deployment.name.clone(), grant)
                .is_some()
            {
                return Err(bad("这个 Bot 已有同名 SSH 部署目标"));
            }
        }
        if self.title.is_empty()
            || self.title.len() > 256
            || self.title.chars().any(char::is_control)
        {
            return Err(bad("保险箱项目需要有效的名称"));
        }
        if self
            .value
            .as_ref()
            .is_some_and(|value| value.len() > VALUE_LIMIT || value.contains('\0'))
        {
            return Err(bad("保险箱项目的值最多 64 KB"));
        }
        for field in [
            &mut self.username,
            &mut self.website,
            &mut self.holder,
            &mut self.expiry,
            &mut self.email,
            &mut self.phone,
        ] {
            if let Some(value) = field {
                let value = value.trim();
                if value.len() > 512 || value.chars().any(char::is_control) {
                    return Err(bad("保险箱项目字段格式无效"));
                }
                *field = (!value.is_empty()).then(|| value.to_owned());
            }
        }
        self.value = self.value.filter(|value| !value.trim().is_empty());
        let login = self.username.is_some() || self.website.is_some();
        let card = self.holder.is_some() || self.expiry.is_some();
        let contact = self.email.is_some() || self.phone.is_some();
        match self.kind {
            Kind::Key if self.value.is_some() && !login && !card && !contact => {}
            Kind::Login if (self.value.is_some() || login) && !card && !contact => {}
            Kind::Card if !login && !contact => {
                let number: String = self
                    .value
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !matches!(c, ' ' | '-' | '　'))
                    .collect();
                if !(12..=19).contains(&number.len()) || !number.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(bad("卡号须为 12–19 位数字"));
                }
                self.value = Some(number);
            }
            Kind::Contact if contact && self.value.is_none() && !login && !card => {}
            _ => return Err(bad("请填写此类保险箱项目对应的字段")),
        }
        let title_contains =
            |raw: &str| self.title == raw || (raw.len() >= 8 && self.title.contains(raw));
        let card_in_title = self.kind == Kind::Card
            && self.value.as_ref().is_some_and(|number| {
                self.title
                    .chars()
                    .filter(char::is_ascii_digit)
                    .collect::<String>()
                    .contains(number)
            });
        if card_in_title
            || [&self.value, &self.email, &self.phone]
                .into_iter()
                .flatten()
                .any(|value| title_contains(value))
        {
            return Err(bad("请勿将私密字段填在项目名称里"));
        }
        Ok(self)
    }

    fn summary(&self, id: &str) -> Value {
        let subtitle = match self.kind {
            Kind::Card => self.value.as_ref().map_or_else(String::new, |number| {
                format!(
                    "•••• {}",
                    number
                        .get(number.len().saturating_sub(4)..)
                        .unwrap_or_default()
                )
            }),
            Kind::Contact if self.email.is_some() && self.phone.is_some() => {
                "••••@•••• · ••••".into()
            }
            Kind::Contact if self.email.is_some() => "••••@••••".into(),
            Kind::Contact => "••••".into(),
            Kind::Key | Kind::Login => String::new(),
        };
        let mut summary = json!({"id":id,"kind":self.kind,"title":self.title,"subtitle":subtitle});
        if let Some((template, _)) = self.template_fields() {
            summary["template"] = json!(template.id());
        }
        if let Some(ssh) = &self.ssh {
            summary["ssh"] = json!(ssh);
        }
        if let Some(public_key) = &self.public_key {
            summary["public_key"] = json!(public_key);
        }
        summary
    }

    pub fn deployments(&self) -> &[SshDeployment] {
        self.ssh.as_deref().unwrap_or_default()
    }

    #[cfg(unix)]
    pub fn ssh_bindings_changed(&self, candidate: &Self) -> bool {
        self.ssh_grants != candidate.ssh_grants
    }

    #[cfg(unix)]
    fn access(&self, owner: &str) -> SshAccessByTarget {
        self.ssh_access.clone().unwrap_or_else(|| {
            self.deployments()
                .iter()
                .filter_map(|target| {
                    let id = *self.ssh_grants.get(&target.name)?;
                    let grant = SshGrant {
                        id,
                        access: SshAccess {
                            read: true,
                            upload: true,
                            command: target.target.shell,
                        },
                    };
                    Some((id, BTreeMap::from([(owner.to_owned(), grant)])))
                })
                .collect()
        })
    }

    #[cfg(unix)]
    fn target_grant(
        &self,
        owner: &str,
        bot: &str,
        id: Uuid,
        target: &SshTarget,
    ) -> Option<(Uuid, SshAccess)> {
        let (grant, mut access) = if let Some(grants) = &self.ssh_access {
            let grant = grants.get(&id)?.get(bot)?;
            (grant.id, grant.access)
        } else if owner == bot {
            (
                id,
                SshAccess {
                    read: true,
                    upload: true,
                    command: target.shell,
                },
            )
        } else {
            return None;
        };
        access.command &= target.shell;
        access.any().then_some((grant, access))
    }

    #[cfg(unix)]
    pub fn generated_for(&self, title: &str) -> bool {
        self.public_key.is_some() && self.title == title
    }

    pub fn key_title(&self) -> Option<&str> {
        (self.kind == Kind::Key).then_some(self.title.as_str())
    }

    pub fn ordinary_secret(&self) -> Option<&str> {
        if self.ssh.is_some() {
            return None;
        }
        self.key_title()?;
        self.value.as_deref()
    }

    #[cfg(unix)]
    pub fn deployment_secret(&self) -> Option<&str> {
        self.ssh.as_ref()?;
        self.value.as_deref()
    }
}

fn unavailable() -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "保险箱暂不可用".into())
}

pub fn id(raw: &str) -> Result<String, ApiError> {
    let parsed = Uuid::try_parse(raw).map_err(|_| bad("保险箱项目编号无效"))?;
    Ok(parsed.simple().to_string())
}

pub fn path_is_personal(path: &str) -> bool {
    path == ROUTE
        || path
            .strip_prefix(ROUTE)
            .is_some_and(|tail| tail.starts_with('/'))
}

type Items = BTreeMap<String, BTreeMap<String, Item>>;

fn vault_lock(base: &FsPath) -> Option<fs::File> {
    let lock_path = base.with_extension("lock");
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .ok()
        .and_then(|file| file.lock().ok().map(|()| file))
}

struct CardCandidate {
    key: String,
    bot: String,
    project: String,
    name: String,
}

fn query_card_candidates(
    db: &rusqlite::Connection,
    bots: &std::collections::BTreeSet<String>,
    only_bot: Option<&str>,
) -> Result<Vec<CardCandidate>, ApiError> {
    if bots.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = db.prepare(
        "SELECT action.id,action.bot_id,context.project,
                json_extract(action.request,'$.body.questions[0].secret')
         FROM connector_actions action JOIN task_context context ON context.task_id=action.task_id
         WHERE action.connector=?1 AND action.status='answered'
           AND json_type(action.request,'$.body.questions[0].secret')='text'
           AND json_type(action.request,'$.body.questions[0].secret_fields') IS NULL
           AND (?2 IS NULL OR action.bot_id=?2) ORDER BY action.rowid DESC",
    )?;
    let mut rows = query.query(rusqlite::params![crate::approvals::QUESTION, only_bot])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let Ok(key) = id(&row.get::<_, String>(0)?) else {
            continue;
        };
        let bot: String = row.get(1)?;
        let project: String = row.get(2)?;
        let name: String = row.get(3)?;
        if project.is_empty() || !bots.contains(&bot) || !valid_key_name(&name) {
            continue;
        }
        out.push(CardCandidate {
            key,
            bot,
            project,
            name,
        });
    }
    Ok(out)
}

/// Kept only across the approval commit, never serialized into the action.
pub struct CardChange {
    id: String,
    previous: Option<Item>,
    written: Item,
}

impl std::fmt::Debug for CardChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CardChange").finish_non_exhaustive()
    }
}

/// Open and modify the store while holding its vault lock (never holding `a.db()` across disk I/O
/// except when called from an existing DB write transaction such as `save_key_for_bot`).
pub struct Vault {
    base: PathBuf,
    domain: &'static str,
    items: Items,
}

impl Vault {
    pub fn open_personal(data: &FsPath) -> Result<Self, ApiError> {
        Self::open(personal_path(data), PERSONAL_DOMAIN)
    }

    /// Prepare the authenticated payload using the destination key before replacing local data.
    pub fn prepare_personal_restore(
        mut self,
        data: &FsPath,
    ) -> Result<tempfile::NamedTempFile, ApiError> {
        self.base = personal_path(data);
        self.prepare_payload()
    }

    pub fn open(base: PathBuf, domain: &'static str) -> Result<Self, ApiError> {
        let mut store = Self {
            base,
            domain,
            items: BTreeMap::new(),
        };
        let mut sealed = match fs::read(store.base.with_extension("bin")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(store),
            Err(_) => return Err(unavailable()),
        };
        if sealed.len() < NONCE_LEN {
            return Err(unavailable());
        }
        let (nonce, contents) = sealed.split_at_mut(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| unavailable())?;
        let contents = store
            .key(false)?
            .open_in_place(nonce, Aad::from(domain.as_bytes()), contents)
            .map_err(|_| unavailable())?;
        store.items = serde_json::from_slice(contents).map_err(|_| unavailable())?;
        Ok(store)
    }

    fn key(&self, create: bool) -> Result<LessSafeKey, ApiError> {
        let path = self.base.with_extension("key");
        let bytes: [u8; 32] = match fs::read(&path) {
            Ok(bytes) => bytes.try_into().map_err(|_| unavailable())?,
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                let mut bytes = [0; 32];
                SystemRandom::new()
                    .fill(&mut bytes)
                    .map_err(|_| unavailable())?;
                let mut file =
                    tempfile::NamedTempFile::new_in(path.parent().ok_or_else(unavailable)?)
                        .map_err(|_| unavailable())?;
                file.write_all(&bytes)
                    .and_then(|()| file.as_file().sync_all())
                    .map_err(|_| unavailable())?;
                file.persist_noclobber(&path).map_err(|_| unavailable())?;
                #[cfg(unix)]
                fs::File::open(path.parent().ok_or_else(unavailable)?)
                    .and_then(|dir| dir.sync_all())
                    .map_err(|_| unavailable())?;
                bytes
            }
            Err(_) => return Err(unavailable()),
        };
        Ok(LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &bytes).map_err(|_| unavailable())?,
        ))
    }

    fn persist(&self) -> Result<(), ApiError> {
        self.prepare_payload()?
            .persist(self.base.with_extension("bin"))
            .map_err(|_| unavailable())?;
        Ok(())
    }

    fn prepare_payload(&self) -> Result<tempfile::NamedTempFile, ApiError> {
        let mut sealed = serde_json::to_vec(&self.items).map_err(|_| unavailable())?;
        let mut nonce = [0; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| unavailable())?;
        self.key(true)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(self.domain.as_bytes()),
                &mut sealed,
            )
            .map_err(|_| unavailable())?;
        let path = self.base.with_extension("bin");
        let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(unavailable)?)
            .map_err(|_| unavailable())?;
        file.write_all(&nonce)
            .and_then(|()| file.write_all(&sealed))
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| unavailable())?;
        Ok(file)
    }

    pub fn list(&self, owner: &str) -> Vec<Value> {
        self.items
            .get(owner)
            .into_iter()
            .flatten()
            .map(|(id, item)| {
                let summary = item.summary(id);
                #[cfg(unix)]
                if item.ssh.is_some() {
                    let mut summary = summary;
                    let access = item.access(owner);
                    summary["ssh_authorizations"] = json!(item
                        .deployments()
                        .iter()
                        .filter_map(|deployment| {
                            let target = item.ssh_grants.get(&deployment.name)?;
                            let bots = access.get(target);
                            Some((
                                &deployment.name,
                                bots.into_iter()
                                    .flat_map(|bots| bots.keys())
                                    .collect::<Vec<_>>(),
                            ))
                        })
                        .collect::<BTreeMap<_, _>>());
                    return summary;
                }
                summary
            })
            .collect()
    }

    pub fn detail(&self, owner: &str, id: &str) -> Result<Response, ApiError> {
        let item = self
            .item(owner, id)
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "没有这个保险箱项目".into()))?;
        let mut item = if item.ssh.is_some() {
            item.summary(id)
        } else if let Some((template, fields)) = item.template_fields() {
            json!({"kind":item.kind, "title":item.title, "template":template.id(), "fields":fields})
        } else {
            serde_json::to_value(item).map_err(|_| unavailable())?
        };
        item["id"] = json!(id);
        Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({"item":item})),
        )
            .into_response())
    }

    pub fn item(&self, owner: &str, id: &str) -> Option<&Item> {
        self.items.get(owner)?.get(id)
    }

    #[cfg(unix)]
    pub fn keys(&self, owner: &str) -> impl Iterator<Item = (&str, &str, &str)> {
        self.items
            .get(owner)
            .into_iter()
            .flatten()
            .filter_map(|(id, item)| Some((id.as_str(), item.key_title()?, item.value.as_deref()?)))
    }

    pub fn run_keys(&self, owner: &str) -> impl Iterator<Item = (&str, &str)> {
        self.items
            .get(owner)
            .into_iter()
            .flat_map(|items| items.values())
            .filter_map(|item| Some((item.key_title()?, item.ordinary_secret()?)))
    }

    #[cfg(unix)]
    pub fn ssh_key(&self, owner: &str, id: &str) -> Option<&str> {
        self.items.get(owner)?.get(id)?.deployment_secret()
    }

    #[cfg(unix)]
    pub fn check_deployment_edit(
        &self,
        owner: &str,
        id: &str,
        before: &[SshDeployment],
    ) -> Result<(), ApiError> {
        let current = self
            .items
            .get(owner)
            .and_then(|items| items.get(id))
            .map_or(&[][..], Item::deployments);
        if current.len() != before.len()
            || !current.iter().zip(before).all(|(a, b)| {
                a.same_connection(b)
                    && (a.target.production == Some(true)) == (b.target.production == Some(true))
            })
        {
            return Err(crate::conflict(
                "SSH 部署目标已被修改，请重新打开密钥后保存",
            ));
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn deployments(
        &self,
        owner: &str,
    ) -> impl Iterator<Item = (&str, Uuid, &SshDeployment, &str)> {
        self.items
            .get(owner)
            .into_iter()
            .flatten()
            .flat_map(|(id, item)| {
                item.deployments().iter().filter_map(move |deployment| {
                    Some((
                        id.as_str(),
                        *item.ssh_grants.get(&deployment.name)?,
                        deployment,
                        item.value.as_deref()?,
                    ))
                })
            })
    }

    #[cfg(unix)]
    pub fn ssh_targets<'a>(&'a self, bot: &'a str) -> impl Iterator<Item = SshKeyTarget<'a>> + 'a {
        self.items.get(bot).into_iter().flat_map(move |items| {
            items.iter().flat_map(move |(key_id, item)| {
                item.deployments().iter().filter_map(move |deployment| {
                    let id = *item.ssh_grants.get(&deployment.name)?;
                    Some(SshKeyTarget {
                        key_id,
                        key_title: &item.title,
                        id,
                        deployment,
                        secret: item.deployment_secret()?,
                        grant: item.target_grant(bot, bot, id, &deployment.target),
                    })
                })
            })
        })
    }

    #[cfg(unix)]
    pub fn set_ssh_access(
        &mut self,
        bot: &str,
        target: Uuid,
        access: SshAccess,
    ) -> Result<bool, ApiError> {
        let (name, current, can_command) = self
            .ssh_targets(bot)
            .find(|entry| entry.id == target)
            .map(|entry| {
                (
                    entry.deployment.name.as_str(),
                    entry.grant.map(|(_, access)| access).unwrap_or_default(),
                    entry.deployment.target.shell,
                )
            })
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "找不到这个 SSH 部署目标".into()))?;
        if access.command && !can_command {
            return Err(bad("这个连接只允许 SFTP 文件操作。"));
        }
        if access == current {
            return Ok(false);
        }
        if access.any()
            && self.ssh_targets(bot).any(|entry| {
                entry.id != target && entry.grant.is_some() && entry.deployment.name == name
            })
        {
            return Err(crate::conflict("这个 Bot 已有同名 SSH 部署目标"));
        }
        let item = self
            .items
            .get_mut(bot)
            .and_then(|items| {
                items
                    .values_mut()
                    .find(|item| item.ssh_grants.values().any(|id| *id == target))
            })
            .ok_or_else(unavailable)?;
        let mut grants = item.access(bot);
        let by_bot = grants.entry(target).or_default();
        if access.any() {
            by_bot.insert(
                bot.to_owned(),
                SshGrant {
                    id: Uuid::new_v4(),
                    access,
                },
            );
        } else {
            by_bot.remove(bot);
        }
        grants.retain(|_, grants| !grants.is_empty());
        item.ssh_access = Some(grants);
        self.persist()?;
        Ok(true)
    }

    pub fn put(
        &mut self,
        owner: &str,
        id: &str,
        item: Item,
        validate: impl FnOnce(&Item, Option<&Item>) -> Result<(), ApiError>,
    ) -> Result<(), ApiError> {
        let saved = self.items.get(owner).and_then(|items| items.get(id));
        #[allow(unused_mut)]
        let mut item = item.checked(saved)?;
        #[cfg(unix)]
        if !item.deployments().is_empty() {
            let mut access = saved.map_or_else(BTreeMap::new, |saved| saved.access(owner));
            if let Some(saved) = saved {
                for deployment in item.deployments() {
                    let binding = item.ssh_grants[&deployment.name];
                    // A policy change or production key rotation invalidates approvals
                    // while keeping the Bots already authorized for this connection.
                    let prior = saved.deployments().iter().find(|prior| {
                        prior.same_connection(deployment)
                            && prior.target.script == deployment.target.script
                    });
                    let Some(previous) = prior
                        .and_then(|prior| saved.ssh_grants.get(&prior.name))
                        .filter(|previous| **previous != binding)
                    else {
                        continue;
                    };
                    if let Some(mut grants) = access.remove(previous) {
                        for grant in grants.values_mut() {
                            grant.id = Uuid::new_v4();
                        }
                        access.insert(binding, grants);
                    }
                }
            }
            access.retain(|target, _| item.ssh_grants.values().any(|id| id == target));
            item.ssh_access = Some(access);
        }
        validate(&item, saved)?;
        if saved == Some(&item) {
            return Ok(());
        }
        self.store(owner, id, item)
    }

    #[cfg(unix)]
    pub fn put_imported_ssh(
        &mut self,
        bot: &str,
        id: &str,
        item: Item,
        access: SshAccess,
    ) -> Result<(), ApiError> {
        if self.item(bot, id).is_some() {
            return Err(crate::conflict("这个保险箱项目已存在"));
        }
        let mut item = item.checked(None)?;
        let [deployment] = item.deployments() else {
            return Err(bad("保险箱项目格式无效"));
        };
        if access.command && !deployment.target.shell {
            return Err(bad("这个连接只允许 SFTP 文件操作。"));
        }
        if self
            .ssh_targets(bot)
            .any(|target| target.grant.is_some() && target.deployment.name == deployment.name)
        {
            return Err(crate::conflict("这个 Bot 已有同名 SSH 部署目标"));
        }
        let binding = item.ssh_grants[&deployment.name];
        item.ssh_access = Some(BTreeMap::from([(
            binding,
            BTreeMap::from([(
                bot.to_owned(),
                SshGrant {
                    id: Uuid::new_v4(),
                    access,
                },
            )]),
        )]));
        self.store(bot, id, item)
    }

    fn store(&mut self, owner: &str, id: &str, item: Item) -> Result<(), ApiError> {
        self.items
            .entry(owner.to_owned())
            .or_default()
            .insert(id.to_owned(), item);
        self.persist()
    }

    pub fn insert_card_key(
        &mut self,
        owner: &str,
        raw_id: &str,
        mut item: Item,
        validate: impl FnOnce(&Self, &str, &Item, Option<&Item>) -> Result<(), ApiError>,
    ) -> Result<Option<CardChange>, ApiError> {
        let mut id = id(raw_id)?;
        item.check_bot_template()?;
        if let Some(saved) = self.item(owner, &id) {
            if saved == &item.checked(None)? {
                return Ok(None);
            }
            return Err(crate::conflict("保险箱已有此项目"));
        }
        // A follow-up card can supply missing fields, never replace an existing
        // secret or reinterpret an older scalar, private key or SSH deployment.
        if let Some(patch) = &item.fields {
            if !vault_templates::valid_field_names(&patch.keys().cloned().collect::<Vec<_>>())
                || patch.values().any(|v| v.trim().is_empty())
            {
                return Err(bad("保险箱项目字段格式无效"));
            }
            if let Some((existing, saved)) = self
                .items
                .get(owner)
                .into_iter()
                .flatten()
                .find(|(_, value)| value.key_title() == Some(&item.title))
            {
                let (template, fields) = saved
                    .template_fields()
                    .ok_or_else(|| crate::conflict("这个 Bot 已有同名密钥"))?;
                // Adding a field to a scalar changes the file format. Only a
                // manual edit in the vault can opt an existing script into JSON.
                if template == Template::Apple || scalar_key(template, &fields).is_some() {
                    return Err(crate::conflict("这个 Bot 已有同名密钥"));
                }
                // A retry after a crash can find the patch under the original
                // item's id before the approval transaction was committed.
                if patch
                    .iter()
                    .all(|(key, value)| fields.get(key) == Some(value))
                {
                    return Ok(None);
                }
                if matches!(template, Template::Imap | Template::Pop3)
                    && patch.contains_key("out_port")
                    && !patch.contains_key("out_host")
                    && !fields.contains_key("out_host")
                {
                    return Err(bad("保险箱项目字段格式无效"));
                }
                if patch.keys().any(|key| {
                    fields
                        .keys()
                        .any(|existing| existing.eq_ignore_ascii_case(key))
                }) {
                    return Err(crate::conflict("保险箱已有此项目"));
                }
                id.clone_from(existing);
                item.template = Some(template.id().into());
            }
        }
        self.check_key_name(owner, &id, &item)?;
        let previous = self.item(owner, &id);
        let written = item.checked(previous)?;
        validate(self, &id, &written, previous)?;
        let previous = previous.cloned();
        self.store(owner, &id, written.clone())?;
        Ok(Some(CardChange {
            id,
            previous,
            written,
        }))
    }

    pub fn rollback_card(&mut self, owner: &str, change: CardChange) -> Result<(), ApiError> {
        // A concurrent human edit must not be rolled back with a failed answer.
        if self.item(owner, &change.id) != Some(&change.written) {
            return Err(crate::conflict("后台已变化，请重新读取。"));
        }
        match change.previous {
            Some(previous) => self.store(owner, &change.id, previous),
            None => self.remove(owner, &change.id),
        }
    }

    fn check_key_name(&self, scope: &str, id: &str, item: &Item) -> Result<(), ApiError> {
        if item.kind == Kind::Key
            && self.items.get(scope).is_some_and(|items| {
                items.iter().any(|(other, value)| {
                    other != id
                        && value.kind == Kind::Key
                        && value.title.eq_ignore_ascii_case(item.title.trim())
                })
            })
        {
            return Err(crate::conflict("这个 Bot 已有同名密钥"));
        }
        Ok(())
    }

    fn has_pending_card_candidates(&self, account: &str, candidates: &[CardCandidate]) -> bool {
        candidates.iter().any(|candidate| {
            let scope = bot_scope(account, &candidate.bot);
            self.item(&scope, &candidate.key)
                .or_else(|| self.item(account, &candidate.key))
                .is_some_and(|item| {
                    item.kind == Kind::Key && item.title == candidate.name && item.value.is_some()
                })
        })
    }

    /// Only a historical answered card can link an account item to a specific workspace copy.
    fn consolidate_card_keys(
        &mut self,
        a: &App,
        db: &rusqlite::Connection,
        account: &str,
        only_bot: Option<&str>,
    ) -> Result<(), ApiError> {
        let bots: std::collections::BTreeSet<_> = personal_bots(db, only_bot)?
            .into_iter()
            .map(|(bot, _)| bot)
            .collect();
        if !self.items.contains_key(account)
            && !bots
                .iter()
                .any(|bot| self.items.contains_key(&bot_scope(account, bot)))
        {
            return Ok(());
        }
        let candidates = query_card_candidates(db, &bots, only_bot)?;
        self.consolidate_card_candidates(a, account, &candidates)
    }

    fn consolidate_card_candidates(
        &mut self,
        a: &App,
        account: &str,
        candidates: &[CardCandidate],
    ) -> Result<(), ApiError> {
        let mut changed = false;
        let mut copies = Vec::new();
        for candidate in candidates {
            let scope = bot_scope(account, &candidate.bot);
            let already_bound = self.item(&scope, &candidate.key).is_some();
            let Some(item) = self
                .item(&scope, &candidate.key)
                .or_else(|| self.item(account, &candidate.key))
                .filter(|item| item.kind == Kind::Key && item.title == candidate.name)
                .cloned()
            else {
                continue;
            };
            let Some(value) = item.value.as_deref() else {
                continue;
            };
            if a.hooks.policy().in_team(a)
                && FsPath::new(&candidate.project).try_exists().unwrap_or(true)
                && a.hooks
                    .execution()
                    .bot_of(a, FsPath::new(&candidate.project))
                    .ok()
                    .as_ref()
                    != Some(&candidate.bot)
            {
                return Err(bad("无法核对工作目录里的旧密钥"));
            }
            if !crate::upgrade::has_matching_value(&candidate.project, &candidate.name, value)
                .map_err(|_| bad("无法核对工作目录里的旧密钥"))?
            {
                continue;
            }
            if !already_bound {
                if self.check_key_name(&scope, &candidate.key, &item).is_err() {
                    continue;
                }
                self.items.get_mut(account).unwrap().remove(&candidate.key);
                self.items
                    .entry(scope)
                    .or_default()
                    .insert(candidate.key.clone(), item.clone());
                changed = true;
            }
            copies.push((
                candidate.project.clone(),
                candidate.name.clone(),
                value.to_owned(),
            ));
        }
        // If interrupted, the same card and its now-bound value still identify the copy.
        if changed {
            self.persist()?;
        }
        for (project, name, value) in copies {
            crate::upgrade::remove_matching_value(a, &project, &name, &value)
                .map_err(|_| bad("无法移除工作目录里的旧密钥"))?;
        }
        Ok(())
    }

    pub fn remove(&mut self, owner: &str, id: &str) -> Result<(), ApiError> {
        if let Some(items) = self.items.get_mut(owner) {
            if items.remove(id).is_some() {
                if items.is_empty() {
                    self.items.remove(owner);
                }
                self.persist()?;
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn remove_owner(&mut self, owner: &str) -> Result<(), ApiError> {
        let mut changed = self.items.remove(owner).is_some();
        for item in self.items.values_mut().flat_map(|items| items.values_mut()) {
            if let Some(targets) = &mut item.ssh_access {
                for grants in targets.values_mut() {
                    changed |= grants.remove(owner).is_some();
                }
                targets.retain(|_, grants| !grants.is_empty());
            }
        }
        if changed {
            self.persist()?;
        }
        Ok(())
    }

    #[cfg(unix)]
    pub fn erase(base: PathBuf) -> Result<(), ApiError> {
        for ext in ["bin", "key"] {
            match fs::remove_file(base.with_extension(ext)) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => return Err(unavailable()),
            }
        }
        Ok(())
    }
}

pub fn personal_owner(a: &App) -> Result<String, ApiError> {
    if a.hooks.policy().shared(a) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "不能打开其他账号的保险箱".into(),
        ));
    }
    a.hooks.lifecycle().personal_vault_owner(a)
}

fn personal(a: &App) -> Result<String, ApiError> {
    personal_owner(a)
}

fn owner(a: &App, headers: &HeaderMap) -> Result<String, ApiError> {
    if a.hooks.policy().workbench_guest(a, headers) == Some(true) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "不能打开其他账号的保险箱".into(),
        ));
    }
    personal(a)
}

fn store(a: &App) -> Result<Vault, ApiError> {
    Vault::open_personal(&a.data_dir())
}

/// The approval handler holds the workbench DB lock for the save and any rollback.
pub fn save_key_for_bot(
    a: &App,
    c: &rusqlite::Connection,
    owner: &str,
    bot: &str,
    raw_id: &str,
    item: Item,
) -> Result<Option<CardChange>, ApiError> {
    if personal(a)? != owner || (!a.hooks.policy().in_team(a) && owner.starts_with("team:")) {
        return Err(ApiError(StatusCode::FORBIDDEN, "保险箱账号已切换".into()));
    }
    require_personal_bot(c, bot)?;
    let scope = bot_scope(owner, bot);
    let _guard = vault_lock(&personal_path(&a.data_dir()));
    let mut vault = store(a)?;
    vault.consolidate_card_keys(a, c, owner, Some(bot))?;
    let inserted = vault.insert_card_key(&scope, raw_id, item, |_, _, _, _| Ok(()))?;
    drop(_guard);
    a.warm_pool.evict_all();
    Ok(inserted)
}

pub fn rollback_card(a: &App, owner: &str, bot: &str, change: CardChange) -> Result<(), ApiError> {
    let _guard = vault_lock(&personal_path(&a.data_dir()));
    store(a)?.rollback_card(&bot_scope(owner, bot), change)
}

pub fn personal_task_authorized(c: &rusqlite::Connection, task: &str) -> rusqlite::Result<bool> {
    let lineage = crate::fleet::lineage(c, task)?;
    if lineage.is_empty() {
        return Ok(false);
    }
    for (task, _) in lineage {
        if crate::default_policy_hooks().workbench_guest_for_task(c, &task)? != Some(false) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn bot_keys(a: &App, bot: &str, task: &str) -> Result<BTreeMap<String, String>, ApiError> {
    let Ok(owner) = personal_owner(a) else {
        return Ok(BTreeMap::new());
    };
    if !a.hooks.policy().in_team(a) && owner.starts_with("team:") {
        return Ok(BTreeMap::new());
    }
    let candidates = {
        let db = a.read_db();
        if crate::task_bot(&db, task)?.as_deref() != Some(bot) {
            return Ok(BTreeMap::new());
        }
        let bots: std::collections::BTreeSet<String> = personal_bots(&db, Some(bot))?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        if bots.is_empty() {
            return Ok(BTreeMap::new());
        }
        if a.hooks.policy().in_team(a) && !personal_task_authorized(&db, task)? {
            return Ok(BTreeMap::new());
        }
        query_card_candidates(&db, &bots, Some(bot))?
    };
    let mut vault = store(a)?;
    if !candidates.is_empty() && vault.has_pending_card_candidates(&owner, &candidates) {
        let _guard = vault_lock(&vault.base);
        vault = store(a)?;
        vault.consolidate_card_candidates(a, &owner, &candidates)?;
    }
    // Older scoped vaults allowed duplicate titles. Never choose between ambiguous filenames.
    let mut names = BTreeMap::new();
    for (name, value) in vault.run_keys(&bot_scope(&owner, bot)) {
        if valid_key_name(name) {
            names
                .entry(name.to_ascii_lowercase())
                .and_modify(|key| *key = None)
                .or_insert_with(|| Some((name.to_owned(), staged_value(value))));
        }
    }
    Ok(names.into_values().flatten().collect())
}

pub fn valid_key_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 64
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Write the authorized keys to this run's own directory. Sandboxed runs mount it read-only.
pub fn stage_keys(
    dir: &FsPath,
    keys: &BTreeMap<String, String>,
    sandbox_group: bool,
) -> io::Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(
        &mut fs::DirBuilder::new(),
        if sandbox_group { 0o750 } else { 0o700 },
    )
    .create(dir)?;
    #[cfg(windows)]
    {
        let _ = sandbox_group;
        fs::create_dir(dir)?;
    }
    for (name, value) in keys {
        if !valid_key_name(name) {
            return Err(io::Error::other("Invalid vault key name"));
        }
        let path = dir.join(name);
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .mode(if sandbox_group { 0o440 } else { 0o400 })
                .write(true)
                .create_new(true)
                .open(&path)?
        };
        #[cfg(windows)]
        let mut file = crate::upgrade::create_private_file(&path)?;
        file.write_all(value.as_bytes())?;
    }
    Ok(())
}

pub fn routes() -> Router<App> {
    Router::new()
        .route(ROUTE, get(list))
        .route(
            "/api/vault/{id}",
            put(save)
                .get(detail)
                .delete(remove)
                .layer(DefaultBodyLimit::max(BODY_LIMIT)),
        )
        .route(
            "/api/vault/bots/{bot}/items/{id}",
            put(save_bot_item)
                .get(bot_item_detail)
                .delete(remove_bot_item)
                .layer(DefaultBodyLimit::max(BODY_LIMIT)),
        )
}

// The workbench database belongs to the current account's Bot list. A grouped conversation
// has no credentials of its own, and a deleted or built-in Bot must not have a writable vault.
fn personal_bots(
    c: &rusqlite::Connection,
    bot: Option<&str>,
) -> rusqlite::Result<Vec<(String, String)>> {
    let special = crate::cat::id(c)?;
    let mut statement = c.prepare(
        "SELECT b.id,b.name FROM bots b LEFT JOIN bot_metadata m ON m.bot_id=b.id
         WHERE m.deleted_at IS NULL AND (?1 IS NULL OR b.id=?1) AND b.provider<>?2
           AND (?3 IS NULL OR b.id<>?3) ORDER BY b.created_at,b.rowid",
    )?;
    let rows = statement.query_map(
        rusqlite::params![bot, crate::rooms::PROVIDER, special],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    rows.collect()
}

fn bot_scope(account: &str, bot: &str) -> String {
    // Prefix with a NUL to keep these keys separate from the existing account keys.
    // Length-prefix the account so different account/Bot pairs cannot share a key.
    format!("\0{}:{account}{bot}", account.len())
}

fn require_personal_bot(c: &rusqlite::Connection, bot: &str) -> Result<(), ApiError> {
    if personal_bots(c, Some(bot))?.is_empty() {
        return Err(ApiError(StatusCode::NOT_FOUND, "找不到这个 Bot".into()));
    }
    Ok(())
}

fn bot_owner(
    a: &App,
    c: &rusqlite::Connection,
    headers: &HeaderMap,
    bot: &str,
) -> Result<String, ApiError> {
    let account = owner(a, headers)?;
    if !a.hooks.policy().in_team(a) && account.starts_with("team:") {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "不能打开其他账号的保险箱".into(),
        ));
    }
    require_personal_bot(c, bot)?;
    Ok(bot_scope(&account, bot))
}

pub async fn list(State(a): State<App>, headers: HeaderMap) -> ApiResult {
    let owner = owner(&a, &headers)?;
    let need_bots = a.hooks.policy().in_team(&a) || !owner.starts_with("team:");
    let (bots, candidates) = if need_bots {
        let c = a.read_db();
        let bots = personal_bots(&c, None)?;
        let bot_set: std::collections::BTreeSet<String> =
            bots.iter().map(|(id, _)| id.clone()).collect();
        let candidates = query_card_candidates(&c, &bot_set, None)?;
        (bots, candidates)
    } else {
        (Vec::new(), Vec::new())
    };
    tokio::task::spawn_blocking(move || {
        let mut vault = store(&a)?;
        if need_bots
            && !candidates.is_empty()
            && vault.has_pending_card_candidates(&owner, &candidates)
        {
            let _guard = vault_lock(&vault.base);
            vault = store(&a)?;
            vault.consolidate_card_candidates(&a, &owner, &candidates)?;
        }
        let bots: Vec<_> = bots
            .into_iter()
            .map(|(bot, name)| {
                json!({"id":bot,"name":name,"items":vault.list(&bot_scope(&owner, &bot))})
            })
            .collect();
        Ok(Json(json!({"items":vault.list(&owner),"bots":bots})))
    })
    .await
    .map_err(|_| unavailable())?
}

fn resolve_vault_target(
    a: &App,
    headers: &HeaderMap,
    bot: Option<&str>,
    load_candidates: bool,
) -> Result<(String, String, Vec<CardCandidate>), ApiError> {
    match bot {
        Some(bot) => {
            let c = a.read_db();
            let scope = bot_owner(a, &c, headers, bot)?;
            let account = personal(a)?;
            let candidates = if load_candidates {
                let bots = std::collections::BTreeSet::from([bot.to_owned()]);
                query_card_candidates(&c, &bots, Some(bot))?
            } else {
                Vec::new()
            };
            Ok((scope, account, candidates))
        }
        None => {
            let account = owner(a, headers)?;
            let candidates = if load_candidates {
                let c = a.read_db();
                let bots: std::collections::BTreeSet<String> = personal_bots(&c, None)?
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect();
                query_card_candidates(&c, &bots, None)?
            } else {
                Vec::new()
            };
            Ok((account.clone(), account, candidates))
        }
    }
}

async fn read_vault_detail(
    a: App,
    headers: HeaderMap,
    bot: Option<&str>,
    raw_id: &str,
) -> Result<Response, ApiError> {
    let (scope, _, _) = resolve_vault_target(&a, &headers, bot, false)?;
    let item_id = id(raw_id)?;
    tokio::task::spawn_blocking(move || store(&a)?.detail(&scope, &item_id))
        .await
        .map_err(|_| unavailable())?
}

async fn mutate_vault(
    a: App,
    target: (String, String, Vec<CardCandidate>),
    raw_id: &str,
    evict_warm: bool,
    op: impl FnOnce(&mut Vault, &str, &str) -> Result<(), ApiError> + Send + 'static,
) -> ApiResult {
    let (scope, account, candidates) = target;
    let item_id = id(raw_id)?;
    let app = a.clone();
    tokio::task::spawn_blocking(move || -> Result<(), ApiError> {
        let _guard = vault_lock(&personal_path(&app.data_dir()));
        let mut vault = store(&app)?;
        if !candidates.is_empty() {
            vault.consolidate_card_candidates(&app, &account, &candidates)?;
        }
        op(&mut vault, &scope, &item_id)
    })
    .await
    .map_err(|_| unavailable())??;
    if evict_warm {
        a.warm_pool.evict_all();
    }
    Ok(Json(json!({"ok":true})))
}

async fn bot_item_detail(
    State(a): State<App>,
    headers: HeaderMap,
    Path((bot, raw_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    read_vault_detail(a, headers, Some(&bot), &raw_id).await
}

async fn save_bot_item(
    State(a): State<App>,
    headers: HeaderMap,
    Path((bot, raw_id)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult {
    let target = resolve_vault_target(&a, &headers, Some(&bot), true)?;
    let item = Item::parse_ordinary(&body)?;
    item.check_bot_template()?;
    if item
        .key_title()
        .is_some_and(|title| !valid_key_name(title.trim()))
    {
        return Err(bad(
            "密钥名须以字母或下划线开头，最多 64 个字母、数字、下划线、点或连字符",
        ));
    }
    mutate_vault(a, target, &raw_id, true, move |vault, scope, id| {
        vault.check_key_name(scope, id, &item)?;
        vault.put(scope, id, item, |_, _| Ok(()))
    })
    .await
}

async fn remove_bot_item(
    State(a): State<App>,
    headers: HeaderMap,
    Path((bot, raw_id)): Path<(String, String)>,
) -> ApiResult {
    let target = resolve_vault_target(&a, &headers, Some(&bot), true)?;
    mutate_vault(a, target, &raw_id, false, |vault, scope, id| {
        vault.remove(scope, id)
    })
    .await
}

async fn detail(
    State(a): State<App>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
) -> Result<Response, ApiError> {
    read_vault_detail(a, headers, None, &raw_id).await
}

async fn save(
    State(a): State<App>,
    headers: HeaderMap,
    Path(raw_id): Path<String>,
    body: Bytes,
) -> ApiResult {
    let target = resolve_vault_target(&a, &headers, None, true)?;
    let item = Item::parse_ordinary(&body)?;
    mutate_vault(a, target, &raw_id, true, move |vault, scope, id| {
        vault.put(scope, id, item, |_, _| Ok(()))
    })
    .await
}

async fn remove(State(a): State<App>, headers: HeaderMap, Path(raw_id): Path<String>) -> ApiResult {
    let target = resolve_vault_target(&a, &headers, None, true)?;
    mutate_vault(a, target, &raw_id, false, |vault, scope, id| {
        vault.remove(scope, id)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request},
    };
    use tower::ServiceExt as _;

    const ID: &str = "a4b4267cc9d441b7b5781639939c5401";
    const ROUTE_ID: &str = "/api/vault/a4b4267cc9d441b7b5781639939c5401";
    const VALUE: &str = "synthetic-private-password";

    fn login(a: &App, owner: &str) {
        a.connectors
            .store
            .update("genmu", |entry| {
                entry
                    .fields
                    .insert("refresh_token".into(), "synthetic".into());
                entry.fields.insert("genmu_id".into(), owner.into());
            })
            .unwrap();
    }

    async fn request(
        a: &App,
        method: Method,
        path: &str,
        body: Value,
        guest: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method.clone()).uri(path);
        if let Some(guest) = guest {
            req = req.header(crate::hooks::TEAM_USER_HEADER, guest);
        }
        let response = routes()
            .with_state(a.clone())
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        if method == Method::GET && path != ROUTE && response.status() == StatusCode::OK {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, 4096).await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap();
        (parts.status, body)
    }

    fn bot_fixture(data: &FsPath) -> App {
        let c = crate::Connection::open_in_memory().unwrap();
        crate::init_db(&c).unwrap();
        c.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES
             ('alpha','First Bot','codex','/fixture'),
             ('beta','Second Bot','claude','/fixture'),
             ('room','Group chat','room','/fixture'),
             ('cat','Built-in cat','codex','/fixture');
             INSERT INTO app_settings(key,value) VALUES('cat_bot','cat');",
        )
        .unwrap();
        let mut app = crate::app(c);
        app.data = std::sync::Arc::new(data.to_path_buf());
        app
    }

    #[tokio::test]
    async fn only_live_personal_bots_have_a_personal_bot_vault() {
        let data = tempfile::tempdir().unwrap();
        let a = bot_fixture(data.path());
        login(&a, "gen11111111");
        let item = json!({"kind":"login","title":"Vault item","value":VALUE});
        let alpha = format!("/api/vault/bots/alpha/items/{ID}");
        assert_eq!(
            request(&a, Method::PUT, &alpha, item.clone(), None).await.0,
            StatusCode::OK
        );
        a.db()
            .execute(
                "INSERT INTO bot_metadata(bot_id,deleted_at) VALUES('alpha','2026-12-04')",
                [],
            )
            .unwrap();
        for bot in ["alpha", "room", "cat", "missing"] {
            let path = format!("/api/vault/bots/{bot}/items/{ID}");
            for method in [Method::GET, Method::PUT, Method::DELETE] {
                assert_eq!(
                    request(&a, method, &path, item.clone(), None).await.0,
                    StatusCode::NOT_FOUND,
                    "{bot} must not have an accessible vault"
                );
            }
        }
        assert_eq!(
            request(&a, Method::GET, ROUTE, Value::Null, None).await.1["bots"],
            json!([{"id":"beta","name":"Second Bot","items":[]}])
        );
    }

    #[test]
    fn matching_old_card_copy_is_retracted_without_losing_other_values() {
        let data = tempfile::tempdir().unwrap();
        let a = bot_fixture(data.path());
        login(&a, "gen11111111");
        let account = personal(&a).unwrap();
        let account = account.as_str();
        let project = fs::canonicalize(data.path()).unwrap().join("workspace");
        let private = project.join(".genmubot");
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join(".gitignore"), "*\n").unwrap();
        let legacy = "export API_KEY='synthetic-current'\nexport DESTINATION='synthetic-other'\n";
        fs::write(private.join("secrets.env"), legacy).unwrap();
        let id = {
            let c = a.db();
            c.execute("INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('task','alpha','','done','fixture')", []).unwrap();
            c.execute(
                "INSERT OR REPLACE INTO task_context VALUES('task','codex',?1,0)",
                [project.to_str().unwrap()],
            )
            .unwrap();
            let card = crate::approvals::ask(&a, &c, "alpha", "task",
                json!([{"question":"A fixture key","options":[],"multiple":false,"secret":"API_KEY"}])).unwrap();
            let id = card["id"].as_str().unwrap();
            c.execute(
                "UPDATE connector_actions SET status='answered' WHERE id=?1",
                [id],
            )
            .unwrap();
            let key = super::id(id).unwrap();
            let mut vault = store(&a).unwrap();
            vault
                .put(
                    account,
                    &key,
                    Item::secret("API_KEY", "synthetic-current"),
                    |_, _| Ok(()),
                )
                .unwrap();
            key
        };
        assert_eq!(
            bot_keys(&a, "alpha", "task").unwrap()["API_KEY"],
            "synthetic-current"
        );
        assert_eq!(
            fs::read_to_string(private.join("secrets.env")).unwrap(),
            "export DESTINATION='synthetic-other'\n"
        );
        assert!(store(&a).unwrap().item(account, &id).is_none());
        assert_eq!(
            store(&a)
                .unwrap()
                .item(&bot_scope(account, "alpha"), &id)
                .unwrap()
                .value
                .as_deref(),
            Some("synthetic-current")
        );
        assert!(bot_keys(&a, "beta", "task").unwrap().is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn saving_vault_secrets_evicts_idle_warm_pool_processes() {
        let dir = tempfile::tempdir().unwrap();
        let a = bot_fixture(dir.path());
        login(&a, "gen11111111");

        // 1. PUT /api/vault/{id} (`save`) evicts idle warm processes.
        let _pid1 = a.warm_pool.seed_for_test(dir.path()).await;
        assert_eq!(a.warm_pool.len(), 1);
        let item = json!({"kind":"login","title":"Account secret","value":VALUE});
        assert_eq!(
            request(&a, Method::PUT, ROUTE_ID, item, None).await.0,
            StatusCode::OK
        );
        assert_eq!(a.warm_pool.len(), 0);

        // 2. PUT /api/vault/bots/{bot}/items/{id} (`save_bot_item`) evicts idle warm processes.
        let _pid2 = a.warm_pool.seed_for_test(dir.path()).await;
        assert_eq!(a.warm_pool.len(), 1);
        let bot_path = format!("/api/vault/bots/alpha/items/{ID}");
        let bot_item = json!({"kind":"key","title":"BOT_SECRET","value":VALUE});
        assert_eq!(
            request(&a, Method::PUT, &bot_path, bot_item, None).await.0,
            StatusCode::OK
        );
        assert_eq!(a.warm_pool.len(), 0);

        // 3. `save_key_for_bot` (approval card secret save) evicts idle warm processes.
        let _pid3 = a.warm_pool.seed_for_test(dir.path()).await;
        assert_eq!(a.warm_pool.len(), 1);
        let card_id = "917d73d4c8364129b7e110394467b485";
        let owner = personal(&a).unwrap();
        {
            let c = a.db();
            save_key_for_bot(
                &a,
                &c,
                &owner,
                "alpha",
                card_id,
                Item::secret("CARD_KEY", VALUE),
            )
            .unwrap();
        }
        assert_eq!(a.warm_pool.len(), 0);
    }

    #[tokio::test]
    async fn oss_personal_vault_works_without_genmu_login() {
        let dir = tempfile::tempdir().unwrap();
        let a = bot_fixture(dir.path());
        let item =
            json!({"kind":"login","title":"OSS Personal","value":VALUE,"username":"local-user"});
        assert_eq!(
            request(&a, Method::PUT, ROUTE_ID, item, None).await.0,
            StatusCode::OK
        );
        let (status, listing) = request(&a, Method::GET, ROUTE, Value::Null, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listing["items"][0]["title"], "OSS Personal");
        assert_eq!(
            request(&a, Method::GET, ROUTE_ID, Value::Null, None)
                .await
                .1["item"]["value"],
            VALUE
        );
        let alpha = format!("/api/vault/bots/alpha/items/{ID}");
        assert_eq!(
            request(
                &a,
                Method::PUT,
                &alpha,
                json!({"kind":"key","title":"API_KEY","value":VALUE}),
                None
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            request(&a, Method::GET, &alpha, Value::Null, None).await.1["item"]["value"],
            VALUE
        );
        assert_eq!(
            request(&a, Method::DELETE, &alpha, Value::Null, None)
                .await
                .0,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn mail_template_patches_survive_reopen_and_stage_only_the_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let a = bot_fixture(dir.path());
        let path = format!("/api/vault/bots/alpha/items/{ID}");
        let address = "owner@example.invalid";
        for fields in [
            json!({"address":"old@example.invalid","password":VALUE,"in_host":"imap.example.invalid"}),
            json!({"address":address,"out_host":"smtp.example.invalid","out_port":"587"}),
            json!({}),
        ] {
            let body = json!({"kind":"key","template":"imap","title":"MAIL","fields":fields});
            assert_eq!(
                request(&a, Method::PUT, &path, body, None).await.0,
                StatusCode::OK
            );
        }
        let listing = request(&a, Method::GET, ROUTE, Value::Null, None).await.1;
        assert_eq!(
            listing["bots"][0]["items"][0],
            json!({"id":ID,"kind":"key","template":"imap","title":"MAIL","subtitle":""})
        );
        let detail = request(&a, Method::GET, &path, Value::Null, None).await.1;
        let mut fields = json!({
            "address":address,"user":address,"password":VALUE,
            "in_host":"imap.example.invalid","in_port":"993",
            "out_host":"smtp.example.invalid","out_port":"587"
        });
        assert_eq!(
            detail["item"],
            json!({"id":ID,"kind":"key","template":"imap","title":"MAIL","fields":fields})
        );

        let vault = store(&a).unwrap();
        let scope = bot_scope(&personal(&a).unwrap(), "alpha");
        let stored = serde_json::to_value(vault.item(&scope, ID).unwrap()).unwrap();
        assert!(stored.get("fields").is_none() && stored.get("template").is_none());
        assert!(stored["value"].as_str().unwrap().contains("_genmubot"));
        a.db()
            .execute(
                "INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key)
                        VALUES('turn','alpha','','running','turn')",
                [],
            )
            .unwrap();
        let keys = bot_keys(&a, "alpha", "turn").unwrap();
        fields["protocol"] = json!("imap");
        assert_eq!(
            serde_json::from_str::<Value>(&keys["MAIL"]).unwrap(),
            fields
        );
        let redactions = a.hooks.execution().vault_tokens(&keys);
        assert!(redactions.contains(&keys["MAIL"]));
        assert!(redactions.iter().any(|secret| secret == VALUE));
    }

    #[test]
    fn receive_only_mail_omits_smtp_and_keeps_custom_login_on_address_change() {
        let save = |fields: Value, previous: Option<&Item>| {
            let body = json!({"kind":"key","template":"pop3","title":"MAIL","fields":fields});
            Item::parse_ordinary(body.to_string().as_bytes())
                .unwrap()
                .checked(previous)
                .unwrap()
        };
        let item = save(
            json!({
                "address":"old@example.invalid","user":"custom","password":VALUE,
                "in_host":"pop.example.invalid","out_port":"465"
            }),
            None,
        );
        let fields = item.template_fields().unwrap().1;
        assert_eq!(fields["in_port"], "995");
        assert!(!fields.contains_key("out_port"));
        let item = save(
            json!({"address":"new@example.invalid","out_host":"smtp.example.invalid"}),
            Some(&item),
        );
        let fields = item.template_fields().unwrap().1;
        assert_eq!(fields["user"], "custom");
        assert_eq!(fields["out_port"], "465");
        let item = save(json!({"user":"","out_host":""}), Some(&item));
        let fields = item.template_fields().unwrap().1;
        assert_eq!(fields["user"], "new@example.invalid");
        assert!(!fields.contains_key("out_host") && !fields.contains_key("out_port"));
    }

    #[test]
    fn custom_fields_keep_scalars_and_support_partial_edits_without_implicit_conversion() {
        let patch = |template: &str, fields: Value| {
            let body = json!({"kind":"key","title":"SERVICE","template":template,"fields":fields});
            Item::parse_ordinary(body.to_string().as_bytes()).unwrap()
        };
        let scalar = Item::secret("SERVICE", "fixture-existing")
            .checked(None)
            .unwrap();
        let with_id = patch("custom", json!({"OpenID":"fixture-id"}))
            .checked(Some(&scalar))
            .unwrap();
        assert!(patch("custom", json!({"value":"","OpenID":"fixture-id"}))
            .checked(Some(&scalar))
            .is_err());
        let extended = patch("custom", json!({"productCode":"fixture-code"}))
            .checked(Some(&with_id))
            .unwrap();
        let read = |item: &Item| {
            serde_json::from_str::<Value>(&staged_value(item.ordinary_secret().unwrap())).unwrap()
        };
        assert_eq!(
            read(&extended),
            json!({"value":"fixture-existing","OpenID":"fixture-id","productCode":"fixture-code"})
        );
        let reduced = patch("custom", json!({"OpenID":""}))
            .checked(Some(&extended))
            .unwrap();
        assert_eq!(
            read(&reduced),
            json!({"value":"fixture-existing","productCode":"fixture-code"})
        );
        for fields in [
            json!({"OPENID":"duplicate"}),
            json!({"protocol":"imap"}),
            json!({"_genmubot":"token"}),
        ] {
            assert!(patch("custom", fields).checked(Some(&with_id)).is_err());
        }
        for (template, key) in [("api", "api_key"), ("token", "api_token")] {
            let first = patch(template, json!({key:"fixture-token"}))
                .checked(None)
                .unwrap();
            let more = patch(template, json!({"AppID":"fixture-app"}))
                .checked(Some(&first))
                .unwrap();
            assert_eq!(
                read(&more),
                json!({key:"fixture-token","AppID":"fixture-app"})
            );
        }
    }

    #[test]
    fn a_follow_up_card_never_discards_fields_or_changes_a_scalar_file_to_json() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_personal(dir.path()).unwrap();
        let patch = |name: &str, value: &str| {
            Item::card_fields(
                "SERVICE",
                Fields::from([(name.to_owned(), value.to_owned())]),
            )
        };
        for (template, fields, update) in [
            (
                "imap",
                json!({"address":"owner@example.invalid","password":VALUE,"in_host":"imap.example.invalid"}),
                patch("out_port", "587"),
            ),
            (
                "api",
                json!({"api_key":VALUE}),
                patch("base_url", "https://example.invalid"),
            ),
            ("token", json!({"api_token":VALUE}), patch("AppID", "test")),
        ] {
            let body = json!({"kind":"key","title":"SERVICE","template":template,"fields":fields});
            let item = Item::parse(body.to_string().as_bytes()).unwrap();
            vault.put(template, ID, item, |_, _| Ok(())).unwrap();
            let before = vault.item(template, ID).unwrap().clone();
            let card = uuid::Uuid::new_v4().simple().to_string();
            assert!(vault
                .insert_card_key(template, &card, update, |_, _, _, _| Ok(()))
                .is_err());
            assert!(vault.item(template, ID) == Some(&before));
        }
    }

    #[test]
    fn mail_settings_stay_readable_while_extra_fields_are_redacted() {
        let file = json!({"protocol":"imap","address":"owner@example.invalid",
            "in_port":"993","password":"fixture-private","OpenID":"fixture-id"})
        .to_string();
        let tokens = vault_tokens(std::iter::once(file.as_str()));
        assert_eq!(
            tokens,
            [file, "fixture-private".into(), "fixture-id".into()]
        );
        let custom = json!({"address":"fixture-hidden"}).to_string();
        assert!(vault_tokens(std::iter::once(custom.as_str()))
            .iter()
            .any(|s| s == "fixture-hidden"));
    }

    #[test]
    fn scalar_templates_stage_verbatim_and_plain_json_stays_opaque() {
        for (id, key) in [
            ("token", "api_token"),
            ("service", "service_account_token"),
            ("api", "api_key"),
        ] {
            let secret = format!("  {VALUE}  ");
            let fields = json!({key:secret});
            let body = json!({"kind":"key","title":"BOT_KEY","template":id,"fields":fields});
            let item = Item::parse_ordinary(body.to_string().as_bytes())
                .unwrap()
                .checked(None)
                .unwrap();
            assert_eq!(staged_value(item.ordinary_secret().unwrap()), secret);
            let raw = fields.to_string();
            let ordinary = Item::secret("PLAIN", &raw).checked(None).unwrap();
            assert!(ordinary.summary(ID).get("template").is_none());
            assert_eq!(staged_value(ordinary.ordinary_secret().unwrap()), raw);
        }
    }

    #[test]
    fn templates_reject_mixed_types_invalid_patches_and_private_titles() {
        let body = json!({"kind":"key","title":"MAIL","template":"imap",
            "fields":{"address":"owner@example.invalid","password":VALUE,"in_host":"imap.example.invalid"}});
        let parse = |body: &Value| Item::parse(body.to_string().as_bytes()).unwrap();
        let saved = parse(&body).checked(None).unwrap();
        for change in [
            json!({"kind":"login"}),
            json!({"value":VALUE}),
            json!({"ssh":[]}),
            json!({"template":"pop3"}),
            json!({"template":"unknown"}),
            json!({"fields":null}),
            json!({"fields":{"_genmubot":VALUE}}),
            json!({"fields":{"in_port":"65536"}}),
            json!({"fields":{"password":""}}),
            json!({"fields":{"password":"x".repeat(VALUE_LIMIT)}}),
            json!({"title":format!("mail-{VALUE}"),"fields":{}}),
        ] {
            let mut patch = body.clone();
            patch
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let error = parse(&patch)
                .checked(Some(&saved))
                .err()
                .expect("invalid patch");
            assert!(!error.1.contains(VALUE));
        }
        let plain = Item::secret("MAIL", VALUE);
        assert!(parse(&body).checked(Some(&plain)).is_err());
        assert!(plain.checked(Some(&saved)).is_err());

        // Non-sensitive fields such as email address, host, or database name are valid item titles
        // in personal/shared vaults, while sensitive fields remain blocked from appearing in titles.
        let mail_named_by_address = parse(&json!({
            "kind":"key","title":"owner@example.invalid","template":"imap",
            "fields":{"address":"owner@example.invalid","password":VALUE,"in_host":"imap.example.invalid"}
        }));
        assert!(mail_named_by_address.checked(None).is_ok());

        let db_named_by_db = parse(&json!({
            "kind":"key","title":"analytics_production","template":"database",
            "fields":{"host":"db.example.invalid","port":"5432","database":"analytics_production","username":"app","password":VALUE}
        }));
        assert!(db_named_by_db.checked(None).is_ok());

        // Invalid base_url or host:port inside host field must be rejected, while JSON-escaped secrets are redacted.
        assert!(parse(&json!({
            "kind":"key","title":"BAD_API","template":"api",
            "fields":{"base_url":"not-a-url","api_key":VALUE}
        }))
        .checked(None)
        .is_err());
        assert!(parse(&json!({
            "kind":"key","title":"BAD_HOST","template":"imap",
            "fields":{"address":"owner@example.invalid","password":VALUE,"in_host":"imap.example.invalid:993"}
        })).checked(None).is_err());

        let quoted_secret = "syn\"thetic\\secret";
        let staged = staged_value(
            parse(&json!({
                "kind":"key","title":"DB","template":"database",
                "fields":{"host":"db.example.invalid","port":"5432","database":"app","username":"u","password":quoted_secret}
            }))
            .checked(None)
            .unwrap()
            .ordinary_secret()
            .unwrap(),
        );
        let redactions = vault_tokens([staged.as_str()].into_iter());
        assert!(redactions.iter().any(|t| t == quoted_secret));
        assert!(redactions.iter().any(|t| t == r#"syn\"thetic\\secret"#));
        #[cfg(unix)]
        {
            let ssh = Item::deployment_key("MAIL", VALUE, vec![]);
            assert!(parse(&body).checked(Some(&ssh)).is_err());
            assert!(ssh.checked(Some(&saved)).is_err());
            let (item, _) = Item::parse_team_edit(body.to_string().as_bytes()).unwrap();
            assert!(item.checked(None).is_ok());
        }
    }

    #[tokio::test]
    async fn private_key_templates_are_for_storage_only() {
        let dir = tempfile::tempdir().unwrap();
        let a = bot_fixture(dir.path());
        let private = "-----BEGIN PRIVATE KEY-----\nsynthetic\n-----END PRIVATE KEY-----\n";
        let body = json!({"kind":"key","title":"APP","template":"apple",
            "fields":{"key_id":"example-key","private_key":private}});
        let path = format!("/api/vault/bots/alpha/items/{ID}");
        assert_eq!(
            request(&a, Method::PUT, &path, body.clone(), None).await.0,
            StatusCode::BAD_REQUEST
        );
        #[cfg(unix)]
        assert!(Item::parse_team_edit(body.to_string().as_bytes()).is_err());
        assert_eq!(
            request(&a, Method::PUT, ROUTE_ID, body, None).await.0,
            StatusCode::OK
        );
        let detail = request(&a, Method::GET, ROUTE_ID, Value::Null, None)
            .await
            .1;
        assert_eq!(detail["item"]["fields"]["private_key"], private);
    }

    mod multiline_secret_properties {
        use super::*;
        use proptest::prelude::*;

        fn multiline_secret_strategy() -> impl Strategy<Value = String> {
            prop_oneof![
                // PEM-like multiline private key blocks
                "[A-Za-z0-9+/=]{12,48}".prop_map(|body| format!(
                    "-----BEGIN PRIVATE KEY-----\n{body}\n{body}\n-----END PRIVATE KEY-----\n"
                )),
                // Arbitrary multiline UTF-8 with CRLF, quotes, leading/trailing spaces, Unicode
                prop::collection::vec(
                    prop_oneof![
                        "[^\0]{1,24}",
                        Just("  leading & trailing  ".to_owned()),
                        Just("'single' and \"double\" quotes".to_owned()),
                        Just("export FAKE='1'".to_owned()),
                        Just("中文密钥🔑".to_owned()),
                    ],
                    1..=5,
                )
                .prop_flat_map(|lines| {
                    prop_oneof![Just("\n"), Just("\r\n")].prop_map(move |sep| lines.join(sep))
                })
                .prop_filter("must contain non-whitespace", |s| !s.trim().is_empty()),
            ]
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(64))]

            #[test]
            fn vault_multiline_secret_encrypts_and_roundtrips_byte_for_byte(
                secret in multiline_secret_strategy(),
            ) {
                let dir = tempfile::tempdir().unwrap();
                let title = "MULTILINE_PROP_KEY";
                prop_assume!(secret != title && !title.contains(secret.as_str()));

                let body = serde_json::to_vec(&json!({
                    "kind": "key",
                    "title": title,
                    "value": secret,
                }))
                .unwrap();
                let item = Item::parse_ordinary(&body).unwrap().checked(None).unwrap();

                let mut vault = Vault::open_personal(dir.path()).unwrap();
                vault
                    .put("owner-1", ID, item, |_, _| Ok(()))
                    .unwrap();
                drop(vault);

                let reopened = Vault::open_personal(dir.path()).unwrap();
                let loaded = reopened.item("owner-1", ID).expect("saved vault item");
                prop_assert_eq!(loaded.value.as_deref(), Some(secret.as_str()));
                prop_assert_eq!(loaded.ordinary_secret(), Some(secret.as_str()));

                // Metadata listing must never expose the secret value.
                let listed = serde_json::to_string(&reopened.list("owner-1")).unwrap();
                if secret.len() >= 8 {
                    prop_assert!(!listed.contains(&secret));
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn ssh_targets_and_grants_are_strictly_isolated_per_bot() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open_personal(dir.path()).unwrap();
        let mut host_key = vec![0, 0, 0, 11];
        host_key.extend_from_slice(b"ssh-ed25519");
        host_key.extend_from_slice(&[0, 0, 0, 32]);
        host_key.extend_from_slice(&[7; 32]);
        let host_key_b64 = base64::engine::general_purpose::STANDARD.encode(host_key);

        let body = serde_json::to_vec(&json!({
            "kind": "key",
            "title": "BOT_A_KEY",
            "value": "private-key-a",
            "ssh": [{
                "name": "prod-a",
                "target": {
                    "host": "a.example.invalid",
                    "port": 22,
                    "user": "deploy_a",
                    "host_key": format!("ssh-ed25519 {host_key_b64}"),
                    "shell": true
                }
            }]
        }))
        .unwrap();
        let item = Item::parse(&body).unwrap().checked(None).unwrap();
        vault.put("bot-a", ID, item, |_, _| Ok(())).unwrap();

        // Bot A sees its own SSH server; Bot B must NEVER see or grant Bot A's SSH server.
        let a_targets: Vec<_> = vault.ssh_targets("bot-a").collect();
        assert_eq!(a_targets.len(), 1);
        assert_eq!(a_targets[0].deployment.name, "prod-a");
        let a_target_id = a_targets[0].id;

        assert_eq!(vault.ssh_targets("bot-b").count(), 0);
        let err = vault
            .set_ssh_access(
                "bot-b",
                a_target_id,
                SshAccess {
                    read: true,
                    upload: false,
                    command: false,
                },
            )
            .unwrap_err();
        assert_eq!(err.0, StatusCode::NOT_FOUND);

        // Bot A can grant itself access, and removing Bot A deletes the key completely.
        assert!(vault
            .set_ssh_access(
                "bot-a",
                a_target_id,
                SshAccess {
                    read: true,
                    upload: true,
                    command: true,
                },
            )
            .unwrap());
        vault.remove_owner("bot-a").unwrap();
        assert_eq!(vault.ssh_targets("bot-a").count(), 0);
        assert_eq!(vault.ssh_targets("bot-b").count(), 0);
        assert!(vault.list("bot-b").is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn vault_reads_complete_while_writer_db_lock_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("wal-vault.sqlite3");
        let conn = crate::Connection::open(&db_path).unwrap();
        crate::init_db(&conn).unwrap();
        conn.execute_batch(
            "INSERT INTO bots(id,name,provider,project) VALUES('alpha','First Bot','codex','/fixture');
             INSERT INTO tasks(id,bot_id,prompt,status,idempotency_key) VALUES('t1','alpha','','done','k1');",
        )
        .unwrap();
        let mut a = crate::app(conn);
        a.data = std::sync::Arc::new(dir.path().to_path_buf());
        login(&a, "gen11111111");

        let item = json!({"kind":"key","title":"API_KEY","value":VALUE});
        assert_eq!(
            request(&a, Method::PUT, ROUTE_ID, item.clone(), None)
                .await
                .0,
            StatusCode::OK
        );
        let alpha = format!("/api/vault/bots/alpha/items/{ID}");
        assert_eq!(
            request(&a, Method::PUT, &alpha, item, None).await.0,
            StatusCode::OK
        );

        // Hold the writer Mutex on a background OS thread while running concurrent reads across
        // list, detail, bot_item_detail, and bot_keys.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let a_writer = a.clone();
        let writer_thread = std::thread::spawn(move || {
            let _writer = a_writer.db();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let (list_res, detail_res, bot_detail_res, keys_res) =
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                let a_keys = a.clone();
                let keys_fut =
                    tokio::task::spawn_blocking(move || bot_keys(&a_keys, "alpha", "t1"));
                tokio::join!(
                    request(&a, Method::GET, ROUTE, Value::Null, None),
                    request(&a, Method::GET, ROUTE_ID, Value::Null, None),
                    request(&a, Method::GET, &alpha, Value::Null, None),
                    keys_fut,
                )
            })
            .await
            .expect("vault reads must not deadlock or block on writer a.db()");
        release_tx.send(()).unwrap();
        writer_thread.join().unwrap();

        assert_eq!(list_res.0, StatusCode::OK);
        assert_eq!(detail_res.0, StatusCode::OK);
        assert_eq!(bot_detail_res.0, StatusCode::OK);
        assert_eq!(keys_res.unwrap().unwrap()["API_KEY"], VALUE);
    }
}
