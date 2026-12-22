//! Composite Bot credentials share a field contract between the editor and the vault.
//! Keys without an explicit template remain opaque, including arbitrary JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Template {
    Imap,
    Pop3,
    Smtp,
    Api,
    Token,
    OAuth,
    Cloud,
    Database,
    Apple,
    Service,
    Custom,
}

impl Template {
    pub const ALL: [Self; 11] = [
        Self::Imap,
        Self::Pop3,
        Self::Smtp,
        Self::Api,
        Self::Token,
        Self::OAuth,
        Self::Cloud,
        Self::Database,
        Self::Apple,
        Self::Service,
        Self::Custom,
    ];

    pub fn read(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Imap => "imap",
            Self::Pop3 => "pop3",
            Self::Smtp => "smtp",
            Self::Api => "api",
            Self::Token => "token",
            Self::OAuth => "oauth",
            Self::Cloud => "cloud",
            Self::Database => "database",
            Self::Apple => "apple",
            Self::Service => "service",
            Self::Custom => "custom",
        }
    }

    pub fn fields(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Imap | Self::Pop3 => &[
                ("address", "邮箱地址"),
                ("user", "用户名"),
                ("password", "密码或授权码"),
                ("in_host", "收信服务器"),
                ("in_port", "端口"),
                ("out_host", "发信服务器"),
                ("out_port", "端口"),
            ],
            Self::Smtp => &[
                ("address", "邮箱地址"),
                ("user", "用户名"),
                ("password", "密码或授权码"),
                ("out_host", "发信服务器"),
                ("out_port", "端口"),
            ],
            Self::Api => &[("base_url", "接口地址"), ("api_key", "API Key")],
            Self::Token => &[("api_token", "访问令牌")],
            Self::OAuth => &[
                ("client_id", "客户端 ID"),
                ("client_secret", "客户端密钥"),
                ("package_name", "Android 应用包名"),
            ],
            Self::Cloud => &[
                ("access_key_id", "访问密钥 ID"),
                ("secret_access_key", "访问密钥密文"),
            ],
            Self::Database => &[
                ("host", "服务器地址"),
                ("port", "端口"),
                ("database", "数据库名"),
                ("username", "用户名"),
                ("password", "密码"),
            ],
            Self::Apple => &[
                ("issuer_id", "Issuer ID"),
                ("key_id", "密钥 ID"),
                ("private_key", ".p8"),
            ],
            Self::Service => &[("service_account_token", "服务账号令牌")],
            Self::Custom => &[],
        }
    }

    pub fn optional(self, key: &str) -> bool {
        matches!(
            key,
            "user" | "issuer_id" | "package_name" | "client_secret" | "base_url"
        ) || (matches!(self, Self::Imap | Self::Pop3) && matches!(key, "out_host" | "out_port"))
    }

    pub fn default_value(self, key: &str) -> &'static str {
        match (self, key) {
            (Self::Imap, "in_port") => "993",
            (Self::Pop3, "in_port") => "995",
            (_, "out_port") => "465",
            _ => "",
        }
    }

    pub fn protocol(self) -> Option<&'static str> {
        match self {
            Self::Imap => Some("imap"),
            Self::Pop3 => Some("pop"),
            Self::Smtp => Some("smtp"),
            _ => None,
        }
    }

    pub fn sensitive(self, key: &str) -> bool {
        self.fields().iter().any(|(id, _)| *id == key)
            && matches!(
                key,
                "password"
                    | "api_key"
                    | "api_token"
                    | "client_secret"
                    | "secret_access_key"
                    | "private_key"
                    | "service_account_token"
            )
    }
}

pub const MAX_EXTRA_FIELDS: usize = 16;

pub fn valid_field_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.trim() == name
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | ' '))
        && ![
            "_genmubot",
            "protocol",
            "private_key",
            "__proto__",
            "constructor",
            "prototype",
        ]
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

pub fn valid_field_names(names: &[String]) -> bool {
    (1..=MAX_EXTRA_FIELDS).contains(&names.len())
        && names.iter().enumerate().all(|(index, name)| {
            valid_field_name(name)
                && !names[..index]
                    .iter()
                    .any(|other| other.eq_ignore_ascii_case(name))
        })
}

pub fn valid(key: &str, value: &str) -> bool {
    if value.trim().is_empty() || value.contains('\0') {
        return false;
    }
    match key {
        "in_port" | "out_port" | "port" => {
            value.bytes().all(|c| c.is_ascii_digit())
                && value.parse::<u16>().is_ok_and(|port| port != 0)
        }
        "address" => {
            !value.chars().any(char::is_whitespace)
                && value.split_once('@').is_some_and(|(user, host)| {
                    !user.is_empty() && !host.is_empty() && !host.contains('@')
                })
        }
        "private_key" => {
            value.contains("-----BEGIN PRIVATE KEY-----")
                && value.contains("-----END PRIVATE KEY-----")
        }
        "base_url" => {
            !value.chars().any(char::is_whitespace)
                && (value.starts_with("https://") || value.starts_with("http://"))
                && value
                    .split_once("://")
                    .is_some_and(|(_, rest)| !rest.is_empty() && !rest.starts_with('/'))
        }
        "in_host" | "out_host" | "host" => {
            !value.contains('/')
                && !value.chars().any(char::is_whitespace)
                && if value.starts_with('[') {
                    value.ends_with(']') && value[1..value.len() - 1].contains(':')
                } else {
                    !value.contains(':')
                }
        }
        _ => !value.contains(['\n', '\r']),
    }
}
