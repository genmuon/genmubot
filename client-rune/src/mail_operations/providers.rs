//! Mail provider presets and sign-in form state.
use rune::TextEdit;
use serde_json::{Value, json};

pub struct LoginForm {
    pub provider: String,
    pub address: TextEdit,
    pub user: TextEdit,
    pub password: TextEdit,
    pub incoming: TextEdit,
    pub outgoing: TextEdit,
    pub gmail_password: bool,
    /// The last sign-in failed. Its password stays for another try until the mailbox is left.
    pub failed: bool,
}
impl Default for LoginForm {
    fn default() -> Self {
        Self {
            provider: String::new(),
            address: TextEdit::new(""),
            user: TextEdit::new(""),
            password: TextEdit::new("").secure(),
            incoming: TextEdit::new(""),
            outgoing: TextEdit::new(""),
            gmail_password: false,
            failed: false,
        }
    }
}
pub struct LoginAttempt {
    pub protocol: String,
    pub address: String,
    pub user: String,
    pub incoming: (String, u16),
    pub outgoing: (String, u16),
    password: Vec<u8>,
}
impl Drop for LoginAttempt {
    fn drop(&mut self) {
        self.password.fill(0);
    }
}
impl LoginAttempt {
    pub(crate) fn body(&self) -> Value {
        json!({"protocol":self.protocol,"address":self.address,"user":self.user,"password":String::from_utf8_lossy(&self.password),"in_host":self.incoming.0,"in_port":self.incoming.1.to_string(),"out_host":self.outgoing.0,"out_port":self.outgoing.1.to_string()})
    }
}
impl LoginForm {
    pub fn clear_secret(&mut self) {
        self.password = TextEdit::new("").secure();
        self.failed = false;
    }
    pub fn build_attempt(&self) -> Result<LoginAttempt, String> {
        let provider = provider(&self.provider).ok_or("请选择邮箱服务。")?;
        let address = self.address.text.trim().to_string();
        if !address.contains('@') || address.len() > 320 || address.contains(['\r', '\n']) {
            return Err("邮箱地址不对。".into());
        }
        let parse = |given: &str, default: u16| -> Result<(String, u16), String> {
            let text = given.trim();
            let (host, port) = text
                .rsplit_once(':')
                .map_or((text, default.to_string()), |(h, p)| (h, p.to_string()));
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("服务器端口无效。")?;
            if host.is_empty()
                || host.len() > 253
                || host.contains(['/', '\\', '@', '\r', '\n', ' '])
            {
                return Err("服务器地址无效。".into());
            }
            Ok((host.into(), port))
        };
        let incoming = parse(
            if provider.incoming.is_empty() {
                &self.incoming.text
            } else {
                provider.incoming
            },
            if provider.id == "pop" { 995 } else { 993 },
        )?;
        let outgoing = parse(
            if provider.outgoing.is_empty() {
                &self.outgoing.text
            } else {
                provider.outgoing
            },
            465,
        )?;
        if self.password.text.is_empty() || self.password.text.len() > 4096 {
            return Err("请输入邮箱密码或授权码。".into());
        }
        let secret = self.password.text.as_bytes().to_vec();
        Ok(LoginAttempt {
            protocol: if provider.id == "pop" { "pop" } else { "imap" }.into(),
            address: address.clone(),
            user: if self.user.text.trim().is_empty() {
                address
            } else {
                self.user.text.trim().into()
            },
            incoming,
            outgoing,
            password: secret,
        })
    }
    pub fn take_attempt(&mut self) -> Result<LoginAttempt, String> {
        let attempt = self.build_attempt()?;
        self.clear_secret();
        Ok(attempt)
    }
}
pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub incoming: &'static str,
    pub outgoing: &'static str,
    pub secret: &'static str,
    pub help: &'static str,
    pub help_label: &'static str,
}
macro_rules! providers {
    ($(($id:literal, $name:literal, $in:literal, $out:literal, $sec:literal $(, $help:literal $(, $label:literal)?)?)),* $(,)?) => {[
        $(Provider {
            id: $id, name: $name, incoming: $in, outgoing: $out, secret: $sec,
            help: providers!(@h $($help)?),
            help_label: providers!(@l $($help $(, $label)?)?),
        }),*
    ]};
    (@h) => { "" };
    (@h $h:literal) => { $h };
    (@l) => { "" };
    (@l $h:literal) => { "生成应用密码或授权码" };
    (@l $h:literal, $l:literal) => { $l };
}
// Outlook takes no password from another app: the owner signs in at Microsoft in the browser.
pub const PROVIDERS: [Provider; 11] = providers![
    (
        "gmail",
        "Gmail",
        "imap.gmail.com:993",
        "smtp.gmail.com:465",
        "应用专用密码",
        "https://myaccount.google.com/apppasswords"
    ),
    (
        "outlook",
        "Outlook",
        "outlook.office365.com:993",
        "smtp-mail.outlook.com:587",
        ""
    ),
    (
        "icloud",
        "iCloud",
        "imap.mail.me.com:993",
        "smtp.mail.me.com:587",
        "App 专用密码",
        "https://account.apple.com/account/manage"
    ),
    (
        "yahoo",
        "Yahoo",
        "imap.mail.yahoo.com:993",
        "smtp.mail.yahoo.com:465",
        "应用专用密码",
        "https://login.yahoo.com/account/security"
    ),
    (
        "yahoojp",
        "Yahoo! JAPAN",
        "imap.mail.yahoo.co.jp:993",
        "smtp.mail.yahoo.co.jp:465",
        "Yahoo! JAPAN ID 密码",
        "https://support.yahoo-net.jp/PccMail/s/article/H000007321",
        "先开启 IMAP 访问"
    ),
    (
        "qq",
        "QQ 邮箱",
        "imap.qq.com:993",
        "smtp.qq.com:465",
        "授权码",
        "https://wx.mail.qq.com/"
    ),
    (
        "163",
        "网易 163",
        "imap.163.com:993",
        "smtp.163.com:465",
        "授权码",
        "https://mail.163.com/"
    ),
    (
        "126",
        "网易 126",
        "imap.126.com:993",
        "smtp.126.com:465",
        "授权码",
        "https://mail.126.com/"
    ),
    (
        "aliyun",
        "阿里邮箱",
        "imap.aliyun.com:993",
        "smtp.aliyun.com:465",
        "密码"
    ),
    ("imap", "其他 IMAP", "", "", "密码"),
    ("pop", "其他 POP3", "", "", "密码"),
];
pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}
