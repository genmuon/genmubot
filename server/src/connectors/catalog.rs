//! Service catalog and credential fields.
/// What Cloudflare's consent page starts from; the owner can narrow it there.
const CLOUDFLARE_SCOPES: &str = "offline_access user:read account:read zone.read dns.read dns.write workers-scripts.read workers-scripts.write workers-routes.read workers-routes.write workers-kv-storage.read workers-kv-storage.write workers-r2.read workers-r2.write d1.read d1.write page.read page.write analytics.read";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Auth {
    /// The vendor's hosted MCP server, with dynamic registration or a public OAuth client ID.
    Mcp,
    /// Genmubot's own GitHub App by device code; a private one made earlier keeps working.
    GitHub,
    /// One OAuth client made once in Google Cloud; Google has no self-registration.
    Google,
    /// Apple offers no sign-in for its API, only a .p8 key.
    Apple,
    OnePassword,
    /// No self-registration on offer: the owner pastes a token made at the vendor.
    Token,
}

#[derive(Clone, Copy)]
pub(super) struct Field {
    pub(super) key: &'static str,
    pub(super) label: &'static str,
    /// A key the vendor hands over as a file: the client reads the file, nobody types it.
    pub(super) multiline: bool,
    pub(super) optional: bool,
    pub(super) public: bool,
}
const fn field(key: &'static str, label: &'static str) -> Field {
    Field {
        key,
        label,
        multiline: false,
        optional: false,
        public: false,
    }
}
pub(super) const GOOGLE: &[Field] = &[
    field("client_id", "OAuth 客户端 ID"),
    field("client_secret", "OAuth 客户端密钥"),
];
const PUBLIC_CLIENT: &[Field] = &[Field {
    public: true,
    ..field("client_id", "OAuth 客户端 ID")
}];
const GOOGLE_PLAY: &[Field] = &[
    GOOGLE[0],
    GOOGLE[1],
    Field {
        public: true,
        ..field("package_name", "Android 应用包名")
    },
];
const APPLE: &[Field] = &[
    Field {
        optional: true,
        ..field("issuer_id", "Issuer ID")
    },
    field("key_id", "密钥 ID"),
    Field {
        multiline: true,
        ..field("private_key", ".p8 密钥文件")
    },
];
const ONEPASSWORD: &[Field] = &[Field {
    optional: true,
    ..field("service_account_token", "服务账号令牌")
}];

const TOKEN: &[Field] = &[field("api_token", "访问令牌")];
/// A server the owner added may take a pasted key in place of a sign-in.
const KEY: &[Field] = &[Field {
    optional: true,
    ..field("api_token", "API Key")
}];
const HOSTED_HINT: &str = "官方 MCP。先用 connector_tools 看有哪些工具，再用 connector_call 调用。";

pub(super) struct Connector {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) category: &'static str,
    /// Several connectors can share one saved credential, as Google's APIs do.
    pub(super) vault: &'static str,
    pub(super) auth: Auth,
    pub(super) fields: &'static [Field],
    /// OAuth scope this connector needs; for Google, one of the shared grant.
    pub(super) scope: &'static str,
    pub(super) base: &'static str,
    pub(super) prefixes: &'static [&'static str],
    pub(super) read_posts: &'static [&'static str],
    pub(super) probe: &'static str,
    pub(super) probe_query: &'static [(&'static str, &'static str)],
    pub(super) account: &'static str,
    pub(super) hint: &'static str,
    pub(super) help: &'static str,
}

impl Connector {
    pub(super) fn pasted_mcp_token(&self) -> bool {
        self.auth == Auth::Mcp
            && self
                .fields
                .iter()
                .any(|field| field.key == "api_token" && !field.optional)
    }

    pub(super) fn registered_mcp_client(&self) -> bool {
        self.auth == Auth::Mcp && self.fields.iter().any(|f| f.key == "client_id")
    }
}

const fn hosted(
    id: &'static str,
    name: &'static str,
    category: &'static str,
    base: &'static str,
) -> Connector {
    Connector {
        id,
        name,
        category,
        vault: id,
        auth: Auth::Mcp,
        fields: &[],
        scope: "",
        base,
        prefixes: &["/"],
        read_posts: &[],
        probe: "",
        probe_query: &[],
        account: "",
        hint: HOSTED_HINT,
        help: "",
    }
}
const fn pasted(
    id: &'static str,
    name: &'static str,
    category: &'static str,
    (base, probe, account): (&'static str, &'static str, &'static str),
    hint: &'static str,
    help: &'static str,
) -> Connector {
    Connector {
        auth: Auth::Token,
        fields: TOKEN,
        probe,
        account,
        hint,
        help,
        ..hosted(id, name, category, base)
    }
}

pub(super) const CONNECTORS: &[Connector] = &[
    Connector {
        auth: Auth::GitHub,
        read_posts: &["/graphql"],
        probe: "/user",
        account: "/login",
        hint: "GitHub REST API。path 例：/user/repos、/repos/{owner}/{repo}/issues、/repos/{owner}/{repo}/pulls。GraphQL 用 POST /graphql。",
        help: "https://github.com/settings/installations",
        ..hosted("github", "GitHub", "代码", "https://api.github.com")
    },
    Connector {
        hint: "Notion 官方 MCP。先用 connector_tools 看有哪些工具，再用 connector_call 调用。",
        help: "https://www.notion.so/profile/integrations",
        ..hosted("notion", "Notion", "效率", "https://mcp.notion.com/mcp")
    },
    Connector {
        scope: CLOUDFLARE_SCOPES,
        hint: "Cloudflare 官方 MCP。先用 connector_tools 看有哪些工具，再用 connector_call 调用。search 查接口，execute 执行。",
        help: "https://dash.cloudflare.com/profile",
        ..hosted("cloudflare", "Cloudflare", "代码", "https://mcp.cloudflare.com/mcp")
    },
    Connector {
        vault: "google",
        auth: Auth::Google,
        fields: GOOGLE,
        // The whole mailbox, so a mail island can sign in over IMAP and SMTP with the same grant.
        scope: "https://mail.google.com/",
        probe: "/users/me/profile",
        account: "/emailAddress",
        hint: "Gmail API v1。path 例：/users/me/messages（query: q, maxResults）、/users/me/messages/{id}、/users/me/threads。发信 POST /users/me/messages/send，body.raw 是 base64url 邮件。",
        help: "https://console.cloud.google.com/apis/credentials",
        ..hosted("gmail", "Gmail", "通信", "https://gmail.googleapis.com/gmail/v1")
    },
    Connector {
        vault: "google",
        auth: Auth::Google,
        fields: GOOGLE,
        scope: "https://www.googleapis.com/auth/drive",
        probe: "/about",
        probe_query: &[("fields", "user(emailAddress)")],
        account: "/user/emailAddress",
        hint: "Drive API v3。path 例：/files（query: q, fields, pageSize）、/files/{id}、导出文档 /files/{id}/export（query: mimeType）。",
        help: "https://console.cloud.google.com/apis/credentials",
        ..hosted("drive", "Google 云端硬盘", "效率", "https://www.googleapis.com/drive/v3")
    },
    Connector {
        vault: "google",
        auth: Auth::Google,
        fields: GOOGLE,
        scope: "https://www.googleapis.com/auth/calendar",
        read_posts: &["/freeBusy"],
        probe: "/users/me/calendarList",
        probe_query: &[("maxResults", "1")],
        account: "/items/0/id",
        hint: "Calendar API v3。path 例：/users/me/calendarList、/calendars/primary/events（query: timeMin, timeMax, singleEvents）。",
        help: "https://console.cloud.google.com/apis/credentials",
        ..hosted("calendar", "Google 日历", "效率", "https://www.googleapis.com/calendar/v3")
    },
    Connector {
        auth: Auth::OnePassword,
        fields: ONEPASSWORD,
        probe: "/vaults",
        hint: "只列元数据，永远不返回密码等字段值：GET /vaults、GET /items（query: vault）。",
        help: "https://start.1password.com/developer-tools/infrastructure-secrets/serviceaccount",
        ..hosted("1password", "1Password", "密码管理器", "")
    },
    Connector {
        auth: Auth::Apple,
        fields: APPLE,
        prefixes: &["/v1/", "/v2/", "/v3/"],
        probe: "/v1/apps",
        probe_query: &[("limit", "1")],
        account: "/data/0/attributes/name",
        hint: "App Store Connect API。先用 GET /v1/apps 查可访问的 App，再查 /v1/apps/{id}/appStoreVersions、/v1/builds 或 /v1/apps/{id}/customerReviews。用 POST /v1/customerReviewResponses 公开回复或覆盖现有回复。已有构建通过 /v1/reviewSubmissions 和 /v1/reviewSubmissionItems 加入审核，再 PATCH /v1/reviewSubmissions/{id} 提交。仅待开发者发布的已批准版本用 POST /v1/appStoreVersionReleaseRequests；请求使用 Apple 的 JSON:API 结构。写入仍按任务的连接器审批执行。",
        help: "https://appstoreconnect.apple.com/access/integrations/api",
        ..hosted("apple", "App Store Connect", "发布", "https://api.appstoreconnect.apple.com")
    },
    Connector {
        auth: Auth::Google,
        fields: GOOGLE_PLAY,
        scope: "https://www.googleapis.com/auth/androidpublisher",
        prefixes: &["/applications/"],
        hint: "Google Play Developer API v3。用户未指定应用时，可用本连接的 verified_package。GET /applications/{包名}/tracks/production/releases 查正式轨道。GET /applications/{包名}/reviews 读评论，POST /applications/{包名}/reviews/{评论 ID}:reply 以 replyText 公开回复。发布已上传版本时创建 edit、更新轨道、提交 edit。提交时设置 query.changesInReviewBehavior=ERROR_IF_IN_REVIEW，保留正在进行的审核。需要 Play 管理中心对应权限。",
        help: "https://console.cloud.google.com/apis/credentials",
        ..hosted("google_play", "Google Play 管理中心", "发布", "https://androidpublisher.googleapis.com/androidpublisher/v3")
    },
    hosted("gitlab", "GitLab", "代码", "https://gitlab.com/api/v4/mcp"),
    hosted("sentry", "Sentry", "代码", "https://mcp.sentry.dev/mcp"),
    hosted("supabase", "Supabase", "代码", "https://mcp.supabase.com/mcp"),
    hosted("neon", "Neon", "代码", "https://mcp.neon.tech/mcp"),
    hosted("netlify", "Netlify", "代码", "https://netlify-mcp.netlify.app/mcp"),
    hosted("sanity", "Sanity", "代码", "https://mcp.sanity.io"),
    pasted(
        "vercel",
        "Vercel",
        "代码",
        ("https://api.vercel.com", "/v2/user", "/user/username"),
        "Vercel REST API。path 例：/v9/projects、/v6/deployments（query: projectId, limit）、/v13/deployments/{id}。",
        "https://vercel.com/account/tokens",
    ),
    pasted(
        "render",
        "Render",
        "代码",
        ("https://api.render.com/v1", "/owners", "/0/owner/name"),
        "Render API。path 例：/services、/services/{id}/deploys、/services/{id}/env-vars。",
        "https://dashboard.render.com/u/settings#api-keys",
    ),
    hosted("datadog", "Datadog", "代码", "https://mcp.datadoghq.com/api/unstable/mcp-server/mcp"),
    hosted("digitalocean", "DigitalOcean", "代码", "https://mcp.digitalocean.com/mcp"),
    hosted("grafana", "Grafana Cloud", "代码", "https://mcp.grafana.com/mcp"),
    hosted("huggingface", "Hugging Face", "代码", "https://huggingface.co/mcp?login"),
    hosted("postman", "Postman", "代码", "https://mcp.postman.com/mcp"),
    hosted("railway", "Railway", "代码", "https://mcp.railway.com/mcp"),
    hosted("linear", "Linear", "效率", "https://mcp.linear.app/mcp"),
    hosted("atlassian", "Jira 和 Confluence", "效率", "https://mcp.atlassian.com/v1/mcp"),
    hosted("monday", "monday.com", "效率", "https://mcp.monday.com/mcp"),
    hosted("clickup", "ClickUp", "效率", "https://mcp.clickup.com/mcp"),
    hosted("todoist", "Todoist", "效率", "https://ai.todoist.net/mcp"),
    hosted("airtable", "Airtable", "效率", "https://mcp.airtable.com/mcp"),
    hosted("miro", "Miro", "效率", "https://mcp.miro.com"),
    hosted("granola", "Granola", "效率", "https://mcp.granola.ai/mcp"),
    hosted("zapier", "Zapier", "效率", "https://mcp.zapier.com/api/mcp/mcp"),
    pasted(
        "asana",
        "Asana",
        "效率",
        ("https://app.asana.com/api/1.0", "/users/me", "/data/name"),
        "Asana REST API。path 例：/workspaces、/projects（query: workspace）、/tasks（query: project, opt_fields）、/tasks/{gid}。",
        "https://app.asana.com/0/my-apps",
    ),
    hosted("dropbox", "Dropbox", "效率", "https://mcp.dropbox.com/mcp"),
    hosted("lark", "Lark", "效率", "https://mcp.larksuite.com/mcp"),
    hosted("ticktick", "TickTick", "效率", "https://mcp.ticktick.com"),
    hosted("dida365", "滴答清单", "效率", "https://mcp.dida365.com"),
    hosted("feishu", "飞书", "效率", "https://mcp.feishu.cn/mcp"),
    pasted(
        "slack",
        "Slack",
        "通信",
        ("https://slack.com/api", "/auth.test", "/user"),
        "Slack Web API。path 例：/conversations.list、/conversations.history（query: channel, limit）、/users.list。发消息 POST /chat.postMessage，body: {channel, text}。",
        "https://api.slack.com/apps",
    ),
    pasted(
        "discord",
        "Discord",
        "通信",
        ("https://discord.com/api/v10", "/users/@me", "/username"),
        "Discord Bot API。path 例：/users/@me/guilds、/guilds/{id}/channels、/channels/{id}/messages（query: limit）。发消息 POST /channels/{id}/messages，body: {content}。",
        "https://discord.com/developers/applications",
    ),
    hosted("resend", "Resend", "通信", "https://mcp.resend.com"),
    hosted("canva", "Canva", "设计", "https://mcp.canva.com/mcp"),
    hosted("webflow", "Webflow", "设计", "https://mcp.webflow.com/mcp"),
    hosted("wix", "Wix", "设计", "https://mcp.wix.com/mcp"),
    pasted(
        "figma",
        "Figma",
        "设计",
        ("https://api.figma.com", "/v1/me", "/handle"),
        "Figma REST API。path 例：/v1/files/{key}、/v1/files/{key}/comments、/v1/images/{key}（query: ids, format）。",
        "https://www.figma.com/files",
    ),
    hosted("stripe", "Stripe", "商务", "https://mcp.stripe.com"),
    hosted("paypal", "PayPal", "商务", "https://mcp.paypal.com/mcp"),
    Connector {
        hint: "Money Forward クラウド会計・確定申告官方 MCP（beta）。先用 connector_tools 看工具；先取事業者情報，跟用户确认是哪个事業者；新建、修改仕訳前先跟用户确认。登录失败多半是公司没开アプリポータル或没给这个人「アプリ連携」「クラウド会計・確定申告」权限，要全権管理者在 Money Forward 管理画面打开。",
        ..hosted(
            "moneyforward",
            "Money Forward クラウド会計",
            "商务",
            "https://beta.mcp.developers.biz.moneyforward.com/mcp/ca/v3",
        )
    },
    hosted("attio", "Attio", "商务", "https://mcp.attio.com/mcp"),
    Connector {
        read_posts: &[
            "/crm/v3/objects/contacts/search",
            "/crm/v3/objects/companies/search",
            "/crm/v3/objects/deals/search",
            "/crm/v3/objects/tickets/search",
        ],
        ..pasted(
            "hubspot",
            "HubSpot",
            "商务",
            ("https://api.hubapi.com", "/account-info/v3/details", ""),
            "HubSpot CRM API。path 例：/crm/v3/objects/contacts、/crm/v3/objects/deals（query: limit, properties）；搜索 POST /crm/v3/objects/contacts/search。",
            "https://app.hubspot.com/",
        )
    },
    pasted(
        "intercom",
        "Intercom",
        "商务",
        ("https://api.intercom.io", "/me", "/name"),
        "Intercom API。path 例：/conversations、/conversations/{id}、/contacts、/tickets。",
        "https://app.intercom.com/a/apps/_/developer-hub",
    ),
    pasted(
        "square",
        "Square",
        "商务",
        ("https://connect.squareup.com/v2", "/merchants", "/merchant/0/business_name"),
        "Square API。path 例：/locations、/payments、/customers、/catalog/list。",
        "https://developer.squareup.com/apps",
    ),
    hosted("posthog", "PostHog", "数据", "https://mcp.posthog.com/mcp"),
    hosted("amplitude", "Amplitude", "数据", "https://mcp.amplitude.com/mcp"),
    hosted("mixpanel", "Mixpanel", "数据", "https://mcp.mixpanel.com/mcp"),
    Connector {
        auth: Auth::Google,
        fields: GOOGLE,
        scope: "https://www.googleapis.com/auth/adwords",
        prefixes: &["/customers/", "/customers:listAccessibleCustomers", "/googleAdsFields:"],
        read_posts: &[
            "/customers/*/googleAds:search",
            "/customers/*/googleAds:searchStream",
            "/googleAdsFields:search",
        ],
        probe: "/customers:listAccessibleCustomers",
        account: "/resourceNames/0",
        hint: "Google Ads API。先用 GET /customers:listAccessibleCustomers 找账号，再用 POST /customers/{id}/googleAds:search（body.query 是 GAQL）查活动、预算、广告和效果。经理账号访问子账号时传 query.login_customer_id。增减预算、创建、暂停或移除广告走 POST /customers/{id}/{资源}:mutate。新建活动先暂停，启用另行确认。",
        help: "https://developers.google.com/google-ads/api/docs/oauth/cloud-project",
        ..hosted("google_ads", "Google Ads", "营销", "https://googleads.googleapis.com/v26")
    },
    Connector {
        fields: TOKEN,
        hint: "Meta 官方广告 MCP。先用 connector_tools 列出工具，再用 connector_call 查广告账号、预算和效果，或创建、暂停和调整广告。新建广告先暂停，启用另行确认。此服务的广告授权不涵盖 Facebook 或 Instagram 客服消息。",
        help: "https://developers.facebook.com/documentation/ads-commerce/ads-ai-connectors/ads-mcp-server/ads-mcp-server-get-started",
        ..hosted("meta_ads", "Meta Ads", "营销", "https://mcp.facebook.com/ads")
    },
    Connector {
        fields: PUBLIC_CLIENT,
        scope: "ads.read ads.write offline.access",
        hint: "X 官方广告 MCP。用 list_ads_accounts、list_campaigns 和 get_account_stats 查账号、活动及效果。新建活动和广告组处于暂停状态，启用投放是单独的操作。",
        help: "https://docs.x.com/x-ads-api/mcp",
        ..hosted("x_ads", "X Ads", "营销", "https://ads-api.x.com/mcp")
    },
    hosted("ahrefs", "Ahrefs", "营销", "https://api.ahrefs.com/mcp/mcp"),
    hosted("semrush", "Semrush", "营销", "https://mcp.semrush.com/v1/mcp"),
    hosted("airwallex", "Airwallex", "财务", "https://mcp.airwallex.com/mcp"),
    hosted("freee", "freee", "财务", "https://mcp.freee.co.jp/mcp"),
    hosted("tradingview", "TradingView", "财务", "https://mcp.tradingview.com/mcp"),
    hosted("futu", "Futu", "财务", "https://mcp.futunn.com/mcp"),
    hosted("moomoo", "moomoo", "财务", "https://mcp.moomoo.com/mcp"),
];

/// Where a vendor's key takes more than one page to get: the page `help` opens, then what to
/// do there, in the vendor's own labels. The rest get the client's one-line step.
pub(super) fn steps(id: &str) -> &'static [&'static str] {
    match id {
        "meta_ads" => &[
            "打开 Meta Ads MCP 设置说明",
            "在 Meta 应用中启用广告 MCP，并为要管理的广告账号授权",
            "创建员工级系统用户令牌，勾选 ads_mcp_management 和 ads_management；只读可用 ads_read",
        ],
        "x_ads" => &[
            "打开 X Ads 设置指南",
            "在 X Developer Console 建立 Native App，应用权限选择 Read and Write，在 Project Access 中选择 Ads Project",
            "在应用中登记下方重定向地址，复制 OAuth 2.0 Client ID，填入下方并保存",
            "用能访问广告账户的 X 账号授权。若个人和团队要同时连接同一 X 账号，各用一个 X 应用",
        ],
        "slack" => &[
            "打开 Slack API",
            "点 Create New App 建一个应用",
            "在 OAuth & Permissions 的 Bot Token Scopes 里加上要用的权限，如 channels:read、channels:history、chat:write",
            "点页面上方的 Install to Workspace 并允许，复制 Bot User OAuth Token",
        ],
        "discord" => &[
            "打开 Discord Developer Portal",
            "新建一个应用",
            "在 Installation 页给 Guild Install 加上 bot，用 Install Link 把它加进你的服务器",
            "在 Bot 页打开 Message Content Intent，点 Reset Token 并复制",
        ],
        "figma" => &[
            "打开 Figma",
            "点左上角的账号菜单，选 Settings",
            "在 Security 页的 Personal access tokens 里点 Generate new token",
            "范围至少勾上 current_user:read 和 file_content:read，生成后马上复制",
        ],
        "hubspot" => &[
            "打开 HubSpot",
            "进 Development → Keys → Service keys，点 Create service key",
            "点 Add new scope 勾上要用的范围，如 crm.objects.contacts.read，再点 Create",
            "点开这个 key，点 Show 再点 Copy",
        ],
        "intercom" => &[
            "打开 Intercom Developer Hub",
            "点 New app 建一个应用",
            "在 Configure → Authentication 里复制 Access token",
        ],
        "square" => &[
            "打开 Square Developer Console",
            "新建一个应用并点开",
            "左侧选 Credentials，顶部切到 Production",
            "在 Production Access token 点 Show，复制",
        ],
        _ => &[],
    }
}

/// Ids of the MCP servers the owner added by address; their vault holds the name and address.
pub(super) const ADDED: &str = "custom-";
/// A server added by address, made into a connector like a built-in one. Each hub keeps the ones
/// its own vault holds ([`super::Hub::connector`]), so one person's servers never show for another.
// Known limit: each registration leaks three short strings for the life of the process, bounded
// by how many servers an owner adds; an owned registry if that ever shows.
pub(super) fn register(id: &str, name: &str, url: Option<&str>) -> &'static Connector {
    let keep = |text: &str| -> &'static str { Box::leak(Box::from(text)) };
    let (base, fields) = match url {
        Some(url) => (keep(url), KEY),
        None => (keep(&format!("stdio://{id}")), &[][..]),
    };
    Box::leak(Box::new(Connector {
        fields,
        ..hosted(keep(id), keep(name), "自定义", base)
    }))
}

/// Only for finding and removing saved credentials. These IDs no longer name callable services.
pub(crate) fn retired_name(id: &str) -> Option<&'static str> {
    Some(match id {
        "1inch" => "1inch",
        "21st" => "21st",
        "2chat" => "2Chat",
        "adspirer" => "Adspirer",
        "agentmail" => "AgentMail",
        "akiflow" => "Akiflow",
        "aleph" => "Aleph",
        "alphavantage" => "Alpha Vantage",
        "amplemarket" => "Amplemarket",
        "ando" => "Ando",
        "apify" => "Apify",
        "apollo" => "Apollo",
        "appsignal" => "AppSignal",
        "artie" => "Artie",
        "atlan" => "Atlan",
        "base44" => "Base44",
        "basecamp" => "Basecamp",
        "beehiiv" => "beehiiv",
        "betterstack" => "Better Stack",
        "bird" => "Bird",
        "blotato" => "Blotato",
        "brex" => "Brex",
        "brightdata" => "Bright Data",
        "browserless" => "Browserless",
        "buffer" => "Buffer",
        "buildkite" => "Buildkite",
        "calendly" => "Calendly",
        "cartesia" => "Cartesia",
        "circleback" => "Circleback",
        "clarify" => "Clarify",
        "clerk" => "Clerk",
        "clickhouse" => "ClickHouse Cloud",
        "close" => "Close",
        "cloud66" => "Cloud 66",
        "cloudinary" => "Cloudinary",
        "cobrain" => "Cobrain",
        "coda" => "Coda",
        "composio" => "Composio",
        "context7" => "Context7",
        "convex" => "Convex",
        "craft" => "Craft",
        "crustdata" => "Crustdata",
        "customerio" => "Customer.io",
        "dart" => "Dart",
        "dataforseo" => "DataForSEO",
        "dealroom" => "Dealroom",
        "deepledger" => "DeepLedger",
        "eden" => "Eden",
        "era" => "Era",
        "evernote" => "Evernote",
        "exa" => "Exa",
        "extend" => "Extend",
        "fal" => "fal",
        "fanvue" => "Fanvue",
        "fastmail" => "Fastmail",
        "fathom" => "Fathom",
        "fellow" => "Fellow",
        "fireflies" => "Fireflies.ai",
        "floot" => "Floot",
        "folk" => "folk",
        "gitbook" => "GitBook",
        "gojiberry" => "Gojiberry",
        "greenhouse" => "Greenhouse",
        "guru" => "Guru",
        "harmonic" => "Harmonic",
        "helium10" => "Helium 10",
        "helpscout" => "Help Scout",
        "hex" => "Hex",
        "higgsfield" => "Higgsfield",
        "highlevel" => "HighLevel",
        "hindsight" => "Hindsight",
        "honcho" => "Honcho",
        "hospitable" => "Hospitable",
        "hostinger" => "Hostinger",
        "ifttt" => "IFTTT",
        "incidentio" => "incident.io",
        "invideo" => "invideo",
        "jobtread" => "JobTread",
        "kajabi" => "Kajabi",
        "kensho" => "Kensho",
        "kit" => "Kit",
        "klaviyo" => "Klaviyo",
        "krisp" => "Krisp",
        "launchdarkly" => "LaunchDarkly",
        "lemlist" => "lemlist",
        "littlebird" => "Littlebird",
        "longbridge" => "Longbridge",
        "lovable" => "Lovable",
        "lusha" => "Lusha",
        "magicpatterns" => "Magic Patterns",
        "magnific" => "Magnific",
        "mailerlite" => "MailerLite",
        "make" => "Make",
        "massive" => "Massive",
        "mem" => "Mem",
        "mercury" => "Mercury",
        "metricool" => "Metricool",
        "mobbin" => "Mobbin",
        "monarch" => "Monarch",
        "mural" => "Mural",
        "navan" => "Navan",
        "northbeam" => "Northbeam",
        "omneky" => "Omneky",
        "openart" => "OpenArt",
        "opusclip" => "OpusClip",
        "otter" => "Otter.ai",
        "pandadoc" => "PandaDoc",
        "paper" => "Paper",
        "parallel" => "Parallel",
        "pennylane" => "Pennylane",
        "picsart" => "Picsart",
        "planetscale" => "PlanetScale",
        "plaud" => "Plaud",
        "prisma" => "Prisma",
        "profound" => "Profound",
        "pylon" => "Pylon",
        "qonto" => "Qonto",
        "quo" => "Quo",
        "raindrop" => "Raindrop.io",
        "ramp" => "Ramp",
        "readai" => "Read AI",
        "readwise" => "Readwise",
        "refero" => "Refero",
        "restream" => "Restream",
        "riverside" => "Riverside",
        "roam" => "Roam Research",
        "runpod" => "Runpod",
        "runway" => "Runway",
        "ryze" => "Ryze AI",
        "scrapecreators" => "Scrape Creators",
        "searchatlas" => "Search Atlas",
        "seranking" => "SE Ranking",
        "servicem8" => "ServiceM8",
        "smartlead" => "Smartlead",
        "snaptrade" => "SnapTrade",
        "spacefast" => "Spacefast",
        "speko" => "Speko",
        "statsig" => "Statsig",
        "sunra" => "Sunra",
        "sunsama" => "Sunsama",
        "superhuman" => "Superhuman Mail",
        "superme" => "SuperMe",
        "supermemory" => "Supermemory",
        "tavily" => "Tavily",
        "tinyfish" => "TinyFish",
        "transcriptapi" => "TranscriptAPI",
        "truthifi" => "Truthifi",
        "trypost" => "TryPost",
        "turso" => "Turso",
        "typeform" => "Typeform",
        "typefully" => "Typefully",
        "upwork" => "Upwork",
        "videogen" => "VideoGen",
        "vidiq" => "vidIQ",
        "wellnessproject" => "Wellness Project",
        "whop" => "Whop",
        "windsor" => "Windsor.ai",
        "withings" => "Withings",
        "workable" => "Workable",
        "workos" => "WorkOS",
        "wpvibe" => "WPVibe",
        "you" => "You.com",
        _ => return None,
    })
}

/// A built-in service; [`super::Hub::connector`] also knows the servers its owner added.
pub(super) fn builtin(id: &str) -> Result<&'static Connector, String> {
    CONNECTORS
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| "Unknown connector".to_string())
}
/// A built-in service, the mailbox, or an id shaped like a server some owner added. Only a hub
/// knows which added servers are its owner's ([`super::Hub::exists`]).
pub fn known(id: &str) -> bool {
    id == crate::mail::CONNECTOR || builtin(id).is_ok() || added(id)
}
/// Whether an id reads like a server some owner added. A desktop watching another computer has
/// only this to go by: that computer's added servers were never registered here.
pub fn added(id: &str) -> bool {
    id.strip_prefix(ADDED).is_some_and(|rest| {
        rest.len() == 12 && rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}
