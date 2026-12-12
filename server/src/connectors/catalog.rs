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
    key: "service_account_token",
    label: "服务账号令牌",
    multiline: false,
    optional: true,
    public: false,
}];

const TOKEN: &[Field] = &[field("api_token", "访问令牌")];
/// A server the owner added may take a pasted key in place of a sign-in.
const KEY: &[Field] = &[Field {
    key: "api_token",
    label: "API Key",
    multiline: false,
    optional: true,
    public: false,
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
        id,
        name,
        category,
        vault: id,
        auth: Auth::Token,
        fields: TOKEN,
        scope: "",
        base,
        prefixes: &["/"],
        read_posts: &[],
        probe,
        probe_query: &[],
        account,
        hint,
        help,
    }
}

pub(super) const CONNECTORS: &[Connector] = &[
    Connector {
        id: "github",
        name: "GitHub",
        category: "代码",
        vault: "github",
        auth: Auth::GitHub,
        fields: &[],
        scope: "",
        base: "https://api.github.com",
        prefixes: &["/"],
        read_posts: &["/graphql"],
        probe: "/user",
        probe_query: &[],
        account: "/login",
        hint: "GitHub REST API。path 例：/user/repos、/repos/{owner}/{repo}/issues、/repos/{owner}/{repo}/pulls。GraphQL 用 POST /graphql。",
        help: "https://github.com/settings/installations",
    },
    Connector {
        id: "notion",
        name: "Notion",
        category: "效率",
        vault: "notion",
        auth: Auth::Mcp,
        fields: &[],
        scope: "",
        base: "https://mcp.notion.com/mcp",
        prefixes: &["/"],
        read_posts: &[],
        probe: "",
        probe_query: &[],
        account: "",
        hint: "Notion 官方 MCP。先用 connector_tools 看有哪些工具，再用 connector_call 调用。",
        help: "https://www.notion.so/profile/integrations",
    },
    Connector {
        id: "cloudflare",
        name: "Cloudflare",
        category: "代码",
        vault: "cloudflare",
        auth: Auth::Mcp,
        fields: &[],
        scope: CLOUDFLARE_SCOPES,
        base: "https://mcp.cloudflare.com/mcp",
        prefixes: &["/"],
        read_posts: &[],
        probe: "",
        probe_query: &[],
        account: "",
        hint: "Cloudflare 官方 MCP。先用 connector_tools 看有哪些工具，再用 connector_call 调用。search 查接口，execute 执行。",
        help: "https://dash.cloudflare.com/profile",
    },
    Connector {
        id: "gmail",
        name: "Gmail",
        category: "通信",
        vault: "google",
        auth: Auth::Google,
        fields: GOOGLE,
        // The whole mailbox, so a mail island can sign in over IMAP and SMTP with the same grant.
        scope: "https://mail.google.com/",
        base: "https://gmail.googleapis.com/gmail/v1",
        prefixes: &["/"],
        read_posts: &[],
        probe: "/users/me/profile",
        probe_query: &[],
        account: "/emailAddress",
        hint: "Gmail API v1。path 例：/users/me/messages（query: q, maxResults）、/users/me/messages/{id}、/users/me/threads。发信 POST /users/me/messages/send，body.raw 是 base64url 邮件。",
        help: "https://console.cloud.google.com/apis/credentials",
    },
    Connector {
        id: "drive",
        name: "Google 云端硬盘",
        category: "效率",
        vault: "google",
        auth: Auth::Google,
        fields: GOOGLE,
        scope: "https://www.googleapis.com/auth/drive",
        base: "https://www.googleapis.com/drive/v3",
        prefixes: &["/"],
        read_posts: &[],
        probe: "/about",
        probe_query: &[("fields", "user(emailAddress)")],
        account: "/user/emailAddress",
        hint: "Drive API v3。path 例：/files（query: q, fields, pageSize）、/files/{id}、导出文档 /files/{id}/export（query: mimeType）。",
        help: "https://console.cloud.google.com/apis/credentials",
    },
    Connector {
        id: "calendar",
        name: "Google 日历",
        category: "效率",
        vault: "google",
        auth: Auth::Google,
        fields: GOOGLE,
        scope: "https://www.googleapis.com/auth/calendar",
        base: "https://www.googleapis.com/calendar/v3",
        prefixes: &["/"],
        read_posts: &["/freeBusy"],
        probe: "/users/me/calendarList",
        probe_query: &[("maxResults", "1")],
        account: "/items/0/id",
        hint: "Calendar API v3。path 例：/users/me/calendarList、/calendars/primary/events（query: timeMin, timeMax, singleEvents）。",
        help: "https://console.cloud.google.com/apis/credentials",
    },
    Connector {
        id: "1password",
        name: "1Password",
        category: "密码管理器",
        vault: "1password",
        auth: Auth::OnePassword,
        fields: ONEPASSWORD,
        scope: "",
        base: "",
        prefixes: &["/"],
        read_posts: &[],
        probe: "/vaults",
        probe_query: &[],
        account: "",
        hint: "只列元数据，永远不返回密码等字段值：GET /vaults、GET /items（query: vault）。",
        help: "https://start.1password.com/developer-tools/infrastructure-secrets/serviceaccount",
    },
    Connector {
        id: "apple",
        name: "App Store Connect",
        category: "发布",
        vault: "apple",
        auth: Auth::Apple,
        fields: APPLE,
        scope: "",
        base: "https://api.appstoreconnect.apple.com",
        prefixes: &["/v1/", "/v2/", "/v3/"],
        read_posts: &[],
        probe: "/v1/apps",
        probe_query: &[("limit", "1")],
        account: "/data/0/attributes/name",
        hint: "App Store Connect API。先用 GET /v1/apps 查可访问的 App，再查 /v1/apps/{id}/appStoreVersions、/v1/builds 或 /v1/apps/{id}/customerReviews。用 POST /v1/customerReviewResponses 公开回复或覆盖现有回复。已有构建通过 /v1/reviewSubmissions 和 /v1/reviewSubmissionItems 加入审核，再 PATCH /v1/reviewSubmissions/{id} 提交。仅待开发者发布的已批准版本用 POST /v1/appStoreVersionReleaseRequests；请求使用 Apple 的 JSON:API 结构。写入仍按任务的连接器审批执行。",
        help: "https://appstoreconnect.apple.com/access/integrations/api",
    },
    Connector {
        id: "google_play",
        name: "Google Play 管理中心",
        category: "发布",
        vault: "google_play",
        auth: Auth::Google,
        fields: GOOGLE_PLAY,
        scope: "https://www.googleapis.com/auth/androidpublisher",
        base: "https://androidpublisher.googleapis.com/androidpublisher/v3",
        prefixes: &["/applications/"],
        read_posts: &[],
        probe: "",
        probe_query: &[],
        account: "",
        hint: "Google Play Developer API v3。用户未指定应用时，可用本连接的 verified_package。GET /applications/{包名}/tracks/production/releases 查正式轨道。GET /applications/{包名}/reviews 读评论，POST /applications/{包名}/reviews/{评论 ID}:reply 以 replyText 公开回复。发布已上传版本时创建 edit、更新轨道、提交 edit。提交时设置 query.changesInReviewBehavior=ERROR_IF_IN_REVIEW，保留正在进行的审核。需要 Play 管理中心对应权限。",
        help: "https://console.cloud.google.com/apis/credentials",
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
    hosted("1inch", "1inch", "代码", "https://api.1inch.com/mcp"),
    hosted("21st", "21st", "代码", "https://21st.dev/api/mcp"),
    hosted("appsignal", "AppSignal", "代码", "https://appsignal.com/api/mcp"),
    hosted("base44", "Base44", "代码", "https://app.base44.com/mcp"),
    hosted("betterstack", "Better Stack", "代码", "https://mcp.betterstack.com"),
    hosted("buildkite", "Buildkite", "代码", "https://mcp.buildkite.com/mcp"),
    hosted("clerk", "Clerk", "代码", "https://mcp.clerk.com/mcp"),
    hosted("clickhouse", "ClickHouse Cloud", "代码", "https://mcp.clickhouse.cloud/mcp"),
    hosted("cloud66", "Cloud 66", "代码", "https://app.cloud66.com/mcp"),
    hosted("context7", "Context7", "代码", "https://mcp.context7.com/mcp"),
    hosted("convex", "Convex", "代码", "https://mcp.convex.dev/mcp"),
    hosted("datadog", "Datadog", "代码", "https://mcp.datadoghq.com/api/unstable/mcp-server/mcp"),
    hosted("digitalocean", "DigitalOcean", "代码", "https://mcp.digitalocean.com/mcp"),
    hosted("floot", "Floot", "代码", "https://mcp.floot.com/mcp"),
    hosted("grafana", "Grafana Cloud", "代码", "https://mcp.grafana.com/mcp"),
    hosted("hostinger", "Hostinger", "代码", "https://mcp.hostinger.com"),
    hosted("huggingface", "Hugging Face", "代码", "https://huggingface.co/mcp?login"),
    hosted("incidentio", "incident.io", "代码", "https://mcp.incident.io/mcp"),
    hosted("launchdarkly", "LaunchDarkly", "代码", "https://mcp.launchdarkly.com/mcp"),
    hosted("lovable", "Lovable", "代码", "https://api.lovable.dev/mcp"),
    hosted("planetscale", "PlanetScale", "代码", "https://mcp.pscale.dev/mcp/planetscale"),
    hosted("postman", "Postman", "代码", "https://mcp.postman.com/mcp"),
    hosted("prisma", "Prisma", "代码", "https://mcp.prisma.io/mcp"),
    hosted("railway", "Railway", "代码", "https://mcp.railway.com/mcp"),
    hosted("runpod", "Runpod", "代码", "https://mcp.runpod.io"),
    hosted("statsig", "Statsig", "代码", "https://api.statsig.com/v1/mcp"),
    hosted("turso", "Turso", "代码", "https://mcp.turso.ai/mcp"),
    hosted("workos", "WorkOS", "代码", "https://mcp.workos.com/mcp"),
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
    hosted("akiflow", "Akiflow", "效率", "https://mcp.akiflow.com/mcp"),
    hosted("basecamp", "Basecamp", "效率", "https://mcp.basecamp.com/mcp"),
    hosted("calendly", "Calendly", "效率", "https://mcp.calendly.com"),
    hosted("circleback", "Circleback", "效率", "https://circleback.ai/api/mcp"),
    hosted("cobrain", "Cobrain", "效率", "https://cobrain.space/mcp"),
    hosted("coda", "Coda", "效率", "https://coda.io/mcp"),
    hosted("composio", "Composio", "效率", "https://connect.composio.dev/mcp"),
    hosted("craft", "Craft", "效率", "https://mcp.craft.do/my/mcp"),
    hosted("dart", "Dart", "效率", "https://mcp.dartai.com/mcp"),
    hosted("dropbox", "Dropbox", "效率", "https://mcp.dropbox.com/mcp"),
    hosted("evernote", "Evernote", "效率", "https://mcp.evernote.com"),
    hosted("fathom", "Fathom", "效率", "https://api.fathom.ai/mcp"),
    hosted("fellow", "Fellow", "效率", "https://fellow.app/mcp"),
    hosted("fireflies", "Fireflies.ai", "效率", "https://mcp.fireflies.ai/mcp"),
    hosted("gitbook", "GitBook", "效率", "https://mcp.gitbook.com/mcp"),
    hosted("guru", "Guru", "效率", "https://api.getguru.com/mcp"),
    hosted("hindsight", "Hindsight", "效率", "https://api.hindsight.vectorize.io/mcp"),
    hosted("honcho", "Honcho", "效率", "https://mcp.honcho.dev"),
    hosted("ifttt", "IFTTT", "效率", "https://ifttt.com/mcp"),
    hosted("krisp", "Krisp", "效率", "https://mcp.krisp.ai/mcp"),
    hosted("lark", "Lark", "效率", "https://mcp.larksuite.com/mcp"),
    hosted("littlebird", "Littlebird", "效率", "https://mcp.littlebird.ai/mcp"),
    hosted("make", "Make", "效率", "https://mcp.make.com/mcp"),
    hosted("mem", "Mem", "效率", "https://mcp.mem.ai/mcp"),
    hosted("otter", "Otter.ai", "效率", "https://mcp.otter.ai/mcp"),
    hosted("plaud", "Plaud", "效率", "https://mcp.plaud.ai/mcp"),
    hosted("raindrop", "Raindrop.io", "效率", "https://api.raindrop.io/rest/v2/ai/mcp"),
    hosted("readai", "Read AI", "效率", "https://api.read.ai/mcp"),
    hosted("readwise", "Readwise", "效率", "https://mcp2.readwise.io/mcp"),
    hosted("roam", "Roam Research", "效率", "https://mcp.roamresearch.com/mcp"),
    hosted("sunsama", "Sunsama", "效率", "https://api.sunsama.com/mcp"),
    hosted("supermemory", "Supermemory", "效率", "https://mcp.supermemory.ai/mcp"),
    hosted("ticktick", "TickTick", "效率", "https://mcp.ticktick.com"),
    hosted("typeform", "Typeform", "效率", "https://api.typeform.com/mcp"),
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
    hosted("2chat", "2Chat", "通信", "https://mcp.2chat.io/mcp"),
    hosted("agentmail", "AgentMail", "通信", "https://mcp.agentmail.to/mcp"),
    hosted("ando", "Ando", "通信", "https://mcp.ando.so/mcp"),
    hosted("bird", "Bird", "通信", "https://mcp.bird.com"),
    hosted("fastmail", "Fastmail", "通信", "https://api.fastmail.com/mcp"),
    hosted("quo", "Quo", "通信", "https://mcp.quo.com/mcp"),
    hosted("resend", "Resend", "通信", "https://mcp.resend.com"),
    hosted("superhuman", "Superhuman Mail", "通信", "https://mcp.mail.superhuman.com/mcp"),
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
    hosted("cartesia", "Cartesia", "设计", "https://mcp.cartesia.ai/mcp"),
    hosted("cloudinary", "Cloudinary", "设计", "https://asset-management.mcp.cloudinary.com/mcp"),
    hosted("fal", "fal", "设计", "https://mcp.fal.ai/mcp"),
    hosted("higgsfield", "Higgsfield", "设计", "https://mcp.higgsfield.ai/mcp"),
    hosted("invideo", "invideo", "设计", "https://mcp.invideo.io/mcp"),
    hosted("magicpatterns", "Magic Patterns", "设计", "https://mcp.magicpatterns.com/mcp"),
    hosted("magnific", "Magnific", "设计", "https://mcp.magnific.com"),
    hosted("mobbin", "Mobbin", "设计", "https://api.mobbin.com/mcp"),
    hosted("mural", "Mural", "设计", "https://mcp-canvas.mural.co/mcp"),
    hosted("openart", "OpenArt", "设计", "https://mcp.openart.ai/mcp"),
    hosted("opusclip", "OpusClip", "设计", "https://mcp.opus.pro/mcp"),
    hosted("paper", "Paper", "设计", "https://mcp.paper.design"),
    hosted("picsart", "Picsart", "设计", "https://api.picsart.com/gen-ai/mcp"),
    hosted("refero", "Refero", "设计", "https://api.refero.design/mcp"),
    hosted("restream", "Restream", "设计", "https://mcp.restream.io/mcp"),
    hosted("riverside", "Riverside", "设计", "https://mcp.riverside.com/mcp"),
    hosted("runway", "Runway", "设计", "https://mcp.runwayml.com/mcp"),
    hosted("spacefast", "Spacefast", "设计", "https://mcp.spacefast.com"),
    hosted("speko", "Speko", "设计", "https://mcp.speko.ai/mcp"),
    hosted("sunra", "Sunra", "设计", "https://mcp.sunra.ai"),
    hosted("videogen", "VideoGen", "设计", "https://mcp.videogen.io/mcp"),
    hosted("wpvibe", "WPVibe", "设计", "https://mcp.wpvibe.ai/mcp"),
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
    hosted("amplemarket", "Amplemarket", "商务", "https://mcp.amplemarket.com/mcp"),
    hosted("apollo", "Apollo", "商务", "https://mcp.apollo.io/mcp"),
    hosted("close", "Close", "商务", "https://mcp.close.com/mcp"),
    hosted("crustdata", "Crustdata", "商务", "https://mcp.crustdata.com/mcp"),
    hosted("dealroom", "Dealroom", "商务", "https://mcp.dealroom.co/mcp"),
    hosted("fanvue", "Fanvue", "商务", "https://mcp.fanvue.com/mcp"),
    hosted("folk", "folk", "商务", "https://mcp.folk.app/mcp"),
    hosted("gojiberry", "Gojiberry", "商务", "https://mcp.gojiberry.ai/mcp"),
    hosted("greenhouse", "Greenhouse", "商务", "https://mcp.greenhouse.io/mcp"),
    hosted("harmonic", "Harmonic", "商务", "https://mcp.api.harmonic.ai/mcp"),
    hosted("helpscout", "Help Scout", "商务", "https://mcp.helpscout.net/mcp"),
    hosted("highlevel", "HighLevel", "商务", "https://services.leadconnectorhq.com/mcp"),
    hosted("hospitable", "Hospitable", "商务", "https://mcp.hospitable.com/mcp"),
    hosted("jobtread", "JobTread", "商务", "https://api.jobtread.com/mcp"),
    hosted("kajabi", "Kajabi", "商务", "https://mcp.kajabi.com/mcp"),
    hosted("lusha", "Lusha", "商务", "https://mcp.lusha.com/mcp"),
    hosted("pandadoc", "PandaDoc", "商务", "https://mcp.pandadoc.com/v1/mcp"),
    hosted("pylon", "Pylon", "商务", "https://mcp.usepylon.com"),
    hosted("servicem8", "ServiceM8", "商务", "https://api.servicem8.com/mcp"),
    hosted("upwork", "Upwork", "商务", "https://mcp.upwork.com/mcp"),
    hosted("whop", "Whop", "商务", "https://mcp.whop.com/mcp"),
    hosted("workable", "Workable", "商务", "https://mcp.workable.com/mcp"),
    hosted("posthog", "PostHog", "数据", "https://mcp.posthog.com/mcp"),
    hosted("amplitude", "Amplitude", "数据", "https://mcp.amplitude.com/mcp"),
    hosted("mixpanel", "Mixpanel", "数据", "https://mcp.mixpanel.com/mcp"),
    hosted("artie", "Artie", "数据", "https://mcp.artie.com/mcp"),
    hosted("atlan", "Atlan", "数据", "https://mcp.atlan.com/mcp"),
    hosted("clarify", "Clarify", "数据", "https://mcp.clarify.io/mcp"),
    hosted("hex", "Hex", "数据", "https://app.hex.tech/mcp"),
    hosted("wellnessproject", "Wellness Project", "数据", "https://wellnessproject.ai/api/mcp"),
    hosted("withings", "Withings", "数据", "https://mcp.withings.com/mcp"),
    Connector {
        id: "google_ads",
        name: "Google Ads",
        category: "营销",
        vault: "google_ads",
        auth: Auth::Google,
        fields: GOOGLE,
        scope: "https://www.googleapis.com/auth/adwords",
        base: "https://googleads.googleapis.com/v26",
        prefixes: &["/customers/", "/customers:listAccessibleCustomers", "/googleAdsFields:"],
        read_posts: &[
            "/customers/*/googleAds:search",
            "/customers/*/googleAds:searchStream",
            "/googleAdsFields:search",
        ],
        probe: "/customers:listAccessibleCustomers",
        probe_query: &[],
        account: "/resourceNames/0",
        hint: "Google Ads API。先用 GET /customers:listAccessibleCustomers 找账号，再用 POST /customers/{id}/googleAds:search（body.query 是 GAQL）查活动、预算、广告和效果。经理账号访问子账号时传 query.login_customer_id。增减预算、创建、暂停或移除广告走 POST /customers/{id}/{资源}:mutate。新建活动先暂停，启用另行确认。",
        help: "https://developers.google.com/google-ads/api/docs/oauth/cloud-project",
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
    hosted("adspirer", "Adspirer", "营销", "https://mcp.adspirer.com/mcp"),
    hosted("ahrefs", "Ahrefs", "营销", "https://api.ahrefs.com/mcp/mcp"),
    hosted("beehiiv", "beehiiv", "营销", "https://mcp.beehiiv.com/mcp"),
    hosted("blotato", "Blotato", "营销", "https://mcp.blotato.com/mcp"),
    hosted("buffer", "Buffer", "营销", "https://mcp.buffer.com/mcp"),
    hosted("customerio", "Customer.io", "营销", "https://mcp.customer.io/mcp"),
    hosted("dataforseo", "DataForSEO", "营销", "https://mcp.dataforseo.com/mcp"),
    hosted("eden", "Eden", "营销", "https://mcp.eden.so/mcp"),
    hosted("helium10", "Helium 10", "营销", "https://mcp.helium10.com/mcp"),
    hosted("kit", "Kit", "营销", "https://app.kit.com/mcp"),
    hosted("klaviyo", "Klaviyo", "营销", "https://mcp.klaviyo.com/mcp"),
    hosted("lemlist", "lemlist", "营销", "https://api.lemlist.com/mcp"),
    hosted("mailerlite", "MailerLite", "营销", "https://mcp.mailerlite.com/mcp"),
    hosted("metricool", "Metricool", "营销", "https://ai.metricool.com/mcp"),
    hosted("northbeam", "Northbeam", "营销", "https://mcp.northbeam.io"),
    hosted("omneky", "Omneky", "营销", "https://mcp.omneky.com/mcp"),
    hosted("profound", "Profound", "营销", "https://mcp.tryprofound.com/mcp"),
    hosted("ryze", "Ryze AI", "营销", "https://mcp.get-ryze.ai/mcp"),
    hosted("seranking", "SE Ranking", "营销", "https://api.seranking.com/mcp"),
    hosted("searchatlas", "Search Atlas", "营销", "https://mcp.searchatlas.com/mcp"),
    hosted("semrush", "Semrush", "营销", "https://mcp.semrush.com/v1/mcp"),
    hosted("smartlead", "Smartlead", "营销", "https://mcp.smartlead.ai/mcp"),
    hosted("trypost", "TryPost", "营销", "https://app.trypost.it/mcp/trypost"),
    hosted("typefully", "Typefully", "营销", "https://mcp.typefully.com/mcp"),
    hosted("vidiq", "vidIQ", "营销", "https://mcp.vidiq.com/mcp"),
    hosted("windsor", "Windsor.ai", "营销", "https://mcp.windsor.ai"),
    hosted("airwallex", "Airwallex", "财务", "https://mcp.airwallex.com/mcp"),
    hosted("aleph", "Aleph", "财务", "https://mcp.getaleph.com/mcp"),
    hosted("alphavantage", "Alpha Vantage", "财务", "https://mcp.alphavantage.co/mcp"),
    hosted("brex", "Brex", "财务", "https://api.brex.com/mcp"),
    hosted("deepledger", "DeepLedger", "财务", "https://mcp.deepledger.ai/mcp"),
    hosted("era", "Era", "财务", "https://mcp.era.app/mcp"),
    hosted("extend", "Extend", "财务", "https://mcp.paywithextend.com/mcp"),
    hosted("freee", "freee", "财务", "https://mcp.freee.co.jp/mcp"),
    hosted("kensho", "Kensho", "财务", "https://kfinance.kensho.com/integrations/mcp"),
    hosted("massive", "Massive", "财务", "https://mcp.massive.com"),
    hosted("mercury", "Mercury", "财务", "https://mcp.mercury.com/mcp"),
    hosted("monarch", "Monarch", "财务", "https://api.monarch.com/mcp"),
    hosted("navan", "Navan", "财务", "https://mcp.navan.com/mcp"),
    hosted("pennylane", "Pennylane", "财务", "https://mcp.pennylane.com/mcp"),
    hosted("qonto", "Qonto", "财务", "https://mcp.qonto.com/mcp"),
    hosted("ramp", "Ramp", "财务", "https://mcp.ramp.com/mcp"),
    hosted("snaptrade", "SnapTrade", "财务", "https://mcp.snaptrade.com/mcp"),
    hosted("tradingview", "TradingView", "财务", "https://mcp.tradingview.com/mcp"),
    hosted("truthifi", "Truthifi", "财务", "https://api.truthifi.com/mcp"),
    hosted("futu", "Futu", "财务", "https://mcp.futunn.com/mcp"),
    hosted("longbridge", "Longbridge", "财务", "https://mcp.longbridge.com"),
    hosted("moomoo", "moomoo", "财务", "https://mcp.moomoo.com/mcp"),
    hosted("apify", "Apify", "搜索", "https://mcp.apify.com"),
    hosted("brightdata", "Bright Data", "搜索", "https://mcp.brightdata.com/mcp"),
    hosted("browserless", "Browserless", "搜索", "https://mcp.browserless.io/mcp"),
    hosted("exa", "Exa", "搜索", "https://mcp.exa.ai/mcp"),
    hosted("parallel", "Parallel", "搜索", "https://search-mcp.parallel.ai/mcp"),
    hosted("scrapecreators", "Scrape Creators", "搜索", "https://api.scrapecreators.com/mcp"),
    hosted("superme", "SuperMe", "搜索", "https://mcp.superme.ai"),
    hosted("tavily", "Tavily", "搜索", "https://mcp.tavily.com/mcp"),
    hosted("tinyfish", "TinyFish", "搜索", "https://agent.tinyfish.ai/mcp"),
    hosted("transcriptapi", "TranscriptAPI", "搜索", "https://transcriptapi.com/mcp"),
    hosted("you", "You.com", "搜索", "https://api.you.com/mcp"),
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
pub(super) fn register(id: &str, name: &str, base: &str) -> &'static Connector {
    let keep = |text: &str| -> &'static str { Box::leak(Box::from(text)) };
    Box::leak(Box::new(Connector {
        fields: KEY,
        ..hosted(keep(id), keep(name), "自定义", keep(base))
    }))
}

pub(super) fn register_stdio(id: &str, name: &str) -> &'static Connector {
    let keep = |text: &str| -> &'static str { Box::leak(Box::from(text)) };
    let base = format!("stdio://{id}");
    Box::leak(Box::new(Connector {
        fields: &[],
        ..hosted(keep(id), keep(name), "自定义", keep(&base))
    }))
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
