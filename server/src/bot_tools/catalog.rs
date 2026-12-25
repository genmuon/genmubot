//! Tool schemas and the instructions sent to each run.
use super::*;

// Returned on demand by `island_guide`, avoiding unconditional prompt bloat on unrelated turns.
const ISLAND_GUIDE: &str = r#"新建或修改挂件。每个挂件在书签栏里有一个书签（手机上在「挂件」页），用户点开后显示在对话旁边。用户说挂件、灵动岛、看板、小组件时用它，保存后立刻出现。

对话里的 genmubot-card 回复卡可单独使用。只输出 JSON，不要调用 island_save 来保存普通回答。先写简短的文字结论，正文不重复数据。用 {"t":"card","p":{"title":"标题","source":"来源"},"c":[...]}，子零件也按 t、p、c 的顺序写，字符串直接显示（卡片 JSON 内写纯文本，勿写 [字](tone:...)）。每个交互控件给唯一 p.key（仅限 [a-zA-Z0-9_-]），切换、输入、勾选只在这台设备上生效。
- 比较几样东西时在 columns 里并排摆多个带 p.title（列名）且标签一致的 pairs（数字写在前、换算和说明放后面括号），heads 依次写名、值、括号三列的列名，如 ["指标","花费","换算"]；line、bars 用 p.label 写图的名字，配 values、labels 和可选 p.unit（纵轴与提示单位）；清单用 rows，c 里只放 row（title 名称、tag 状态、meta 说明、value 数字；进展类每行都写 tag，并用 tone 标出 success 完成、warning 或 iris 进行中、danger 卡住，未开始不写，会按状态归组），heads 按这几个键写列名，如 {"title":"事项","tag":"状态","meta":"截止","value":"预算"}；完成度用 progress（label/value/max，center 写原数），每项画成一整条；badge 用 value（可配 tone）。slider 的 p 含 label/min/max/step/value；input 用 label/value/kind(text、number 或 multiline)；select 用 label/value/options；toggle（开关）、check（清单项，勾选后划掉）、details 用 label 和布尔 value，details 展开才显示 c；filter 用 items 字符串数组和选中的 value。其他零件用 p.when={"field":"范围","eq":"本周"} 随选择显示，开关不写 eq 表示打开时显示。steps 用 items 字符串数组和从 0 起的 current。diff 的 p.patch 是简短的统一差异文本。
- stat、row、text、badge、ring、progress 的 p.value 可写 {"field":"输入名","mul":30,"add":0,"digits":0,"suffix":" USD"}，mul 和 add 也可填另一个数字字段名；不写 digits 时最多显示两位小数、带千分位（年份、编号不要用它计算）。line、bars 的 values 或 draw 的坐标也能这样联动。draw 必须给 p.label 文字说明、width/height 和 shapes，形状同挂件，颜色用主题名，最多 128 个形状和 512 个折线点。
- button 最多两个，只能用 p.action 指定原生动作，名称由应用提供。copy 复制当前内容，reset 还原初值。github 还需 repo（组织/仓库）和 number（PR 编号）；mail 打开原信，reply 打开拟回复，均需 mailbox、address（从 /accounts 同一项取 id 和 address）、folder、id（邮件 ID），reply 可用 field 指向显示中的 input。用 filter 切换原文、译文和草稿。只能用真实标识，不能猜测、发信或更改远端数据。
- 服务器、广告组、账单和版本等用真实数据做快照。确有同一 Bot 的已授权动态挂件时，在 card 的 p.live 写挂件 ID，或使用 button 的 p.action="widget" 加 p.widget 指向它。历史回答不改。只有用户要求持续更新或复杂交互才沿用下面的挂件程序和审批流程。没有授权的数据不编造，不能用回复卡绕过 ask_user 或批准。

挂件是一段 JS 程序，不是网页：调用一次 widget({ needs, sources, view, schedule })。view(ctx) 返回 Genmubot 的零件，各端用原生组件画出来，外观由 Genmubot 统一，零件没有颜色、字号、间距参数；用户要别的风格就如实说挂件只能用 Genmubot 的界面。运行环境是 QuickJS：没有 fetch、DOM、Intl、localStorage，每次调用最多 50 毫秒，代码最大 256 KB。逻辑随便写，模块级变量就是运行中的状态（游戏、计时），关掉面板就没了。

ctx：data[名字] 是数据源的返回（JSON 已解析，还没取到是 undefined），errors[名字] 是出错时的一句话，kept 是 keep() 存下的值（没存过是 null），width 是面板宽度（默认约 270，用户能拉宽），locale 是 App 的语言代码（zh、zh-Hant、ja、en、ko、fr、de 等），currency 是 JPY/USD/CNY，dark 是面板现在是不是深色（draw 里写 #rrggbb 时用），bot_id 是所属 Bot 的 ID，island_id 是当前挂件的 ID。

零件：
- card({cover, source, logo, icon, title, hero, press, fold, folded, key}, ...子)：一张卡片，一件事一张。cover 封面图的网址（贴着卡片顶边，裁成 16:9；文章、地点、专辑、商品这类有主图的才用），source 来源行（简短来源名，如“跑步”，勿拼时间或 · 分隔符），logo 来源旁的小图，icon 来源旁的图标，title 一句结论，hero 一个大数字，fold: true 支持点击折叠展开，folded: true 初始折叠。子零件放细节，两到四项，按钮放最后，最多两个。卡片里不再放卡片，也不用一张卡片包住全部内容。
- text(值, {tone: muted/strong/success/warning/danger/iris, size: small/body/stat/hero, clamp: 行数, align: start/center/end})；字符串和数字直接写也是 text。文字只有四档，hero 每张卡最多一个。颜色只在有含义时用：涨是 success、跌和超额是 danger。
- rows({lined}, ...row)（lined: true 在行间加分隔线，也可直接写 rows(...row)）、row({title, meta, value, image, round, logo, icon, tag, tone, notes, press, open, key}, ...末尾)：列表，每行只放内容和一个操作。image 是行首的缩略图（40pt，方形；round: true 是圆形，放头像），icon 是行首的图标，tag 是行标签，tone 给数值/状态着色，notes 是行下补充说明，key 用于稳定列表项标识（重排/增删时折叠与输入状态不串行）。末尾最多两个 text、badge、icon、button、toggle、check，排在 value 后面：涨跌幅用带 tone 的 text，状态用 badge，开关和勾选直接放 toggle、check（它们的名字由 title 说）。
- icon(名字, {tone: muted/success/warning/danger/info/iris, size: small/large})：一枚图标，帮人一眼认出这一项是什么，不当装饰堆。名字只有这些，别的会报错：search、plus、check、x、star、smile、thumbs-up、thumbs-down、gift、trophy、zap、snowflake、paw、user、bot、calendar、calendar-clock、chart、trending-up、dashboard、grid、list-checks、sliders、mail、inbox、send、reply、archive、trash、file、file-text、folder、paperclip、copy、pencil、newspaper、download、upload、refresh、repeat、store、credit-card、boxes、palette、shield-check、globe、terminal、alert、alert-circle、arrow-left、arrow-up、chevron-left、chevron-right、chevron-down、clock、play、pause、bell、flame、heart、sun、moon、bookmark、filter、link、volume。没有合适的就不放，或用 draw 画。
- pairs([[名, 值], ...])（第三项写 accent/success/warning/danger 就在名称前画一个色点，给旁边的图表当图例）、steps([名...], 当前序号)、badge(文字, success/warning/danger/iris)、stat({label, value, press, selected})。
- 布局：stack(...)、columns(...)（按钮保持自己的宽度，其余平分）、spread(...)、grid({min}, ...)、spacer()。动态列表项和输入框可传 key 保持状态稳定。
- 控件：button(文字, 处理, {variant: primary, tone: danger, icon, disabled})（icon 在文字旁配图标，disabled: true 置灰不可点），input({value, placeholder, kind: text/number/password/date/time/multiline, change, submit, key})（multiline 是多行，便签、备注用；回车换行，Cmd/Ctrl+回车才是 submit），select({value, options, change})，toggle({label, value, change})，check({label, value, change})（待办一行一个，勾上的自动变淡划掉），slider({label, value, min, max, step, change})（label 显示在滑块旁），tabs({value, options, change})（两到五个视图之间切换，如 今日/本周/本月）。
- 图表：bars([数...], [标签...], {label, unit, height})（标签和数一样多就一根柱子一个，否则均匀排开；label 写图表标题，unit 写可选纵轴与悬停提示单位，height 指定高度）、line([数...], [标签...], {label, unit, height})（要对比就传几组数 line([[本周...], [上周...]], 标签, {label, unit, height})，最多四条，颜色依次是 accent、success、warning、danger，下面用带颜色的 pairs 说明哪条是哪条）、ring({value, max, label, center, size, tone})（center 显示在圆环中央，size 指定圆环尺寸）、progress({value, max, label, tone})（横向进度条，预算、额度、完成度）。
- draw({width, height, shapes, press, move, key})：自由画布，坐标按 width×height 拉伸。press 点一下收到 {x, y}；move 按下、拖动、松开都收到 {x, y, phase: down/move/up}（画板、拖动棋子、滑动），和 press 只能写一个，点一下就是没有 move 的 down 加 up；key 点中画布后按键收到 {key: left/right/up/down/enter/space 或单个小写字符}（贪吃蛇、俄罗斯方块、2048）。shapes 每项是 {rect:[x,y,w,h]}、{circle:[cx,cy,r]}、{arc:[cx,cy,r,起,止]}（角度按度，12 点是 0，顺时针；stroke 画弧线，fill 画扇形，饼图和仪表用它）、{line:[[x,y],...]}、{polygon:[[x,y],...]}、{label:[x,y,文字]}，可带 fill、stroke、width、radius、size、opacity（0–1，主题色也能调淡）；颜色是 text/muted/accent/surface/success/warning/danger/iris 或 #rrggbb，弧线和折线描边用不透明的颜色。小游戏、自定义图表都用它。
- image(网址, {alt, size: logo/small/medium/full, ratio: square/wide/tall, round, caption, dark})：small 48pt、medium 96pt、full 撑满；ratio 按比例裁，几张图进 grid 要写同一个 ratio；round 裁成圆形；caption 是图下面一行小字。左图右文写 columns(image(网址, {size: "medium"}), stack(...))。link(文字, 网址)、empty(一句话)。
- 配图：数据里带图（新闻缩略图、封面、海报、商品图、头像）就用上，列表用 row 的 image，一件事的主图用 card 的 cover，一组图用 grid 加同一个 ratio。图片地址只用数据源给的或代码里写死的 https 地址，不要自己编地址；没有图就不配，不拿无关的图充数。
null、false、"" 会被跳过，可以写 cond && 零件。

棋盘类挂件一律用内置的 board({rows, cols, grid, pieces, pick, last, hints, alert, press}) 统一画棋盘（不要用 draw 从零画棋盘，也不要写 #rrggbb 棋盘颜色）：grid 可选 squares、checker（深浅格）、points（下在线上）、holes、lines 或 none；pieces 每项 {at: [行, 列], tone: light/dark/ivory/red/yellow, label, shape: disc/pentagon/x/o}；pick 选中的格、last 上一步的格、hints 能走的格、alert 被将军的格；press 收到 [行, 列]。棋类规则、胜负判定、悔棋和电脑对手直接写在挂件脚本里，配合 board(...) 渲染与交互。

能做的事：keep(值) 存用户录入的内容（最大 256 KB，替换整个值，改代码不会清掉）；Bot 侧想推送或更新挂件数据（ctx.kept）时用 island_patch_data，无需重写 JS 代码，也不会重置授权；request({connector, method, path, query, body, done}) 连接器写操作，主人确认后才发，done(reply, error) 收结果；open(网址)；refresh(名字?) 马上重取数据；every(毫秒, fn) 和 stop(id) 计时器；格式化用 ago(时间)、date(时间, "date"/"time"/"full")、duration(秒)、number(n, 位数)、money(金额, 货币?)。

数据源 sources 最多 8 个，打开面板时由服务器去取，every 秒数（0 只取一次，否则至少 60）定时重取：
- { connector: "github", get: "/path?q=..." } 用主人连好的连接器只读请求，id 用 connector_list 查。
- { connector: "genmubot", get: "/computers" } 只读 Genmubot 自己的数据，地址可带查询参数（如 /usage?days=7、/search?q=词）。能读的只有：{genmubot}。主人点允许之前不读取内容：保存时返回的 data_shape 是代码里固定的公开字段和类型，照着它写 view，不是实时数据的结构。数组中的一项描述元素类型，string|null 等表示可空字段，any 或空对象表示未展开的内容；这里只列常用字段。
- { get: "https://..." } 或 { post: "https://...", body } 取公网接口。
- 要密钥就在 needs 写 "secret:名字"，header 里写 "{secret:名字}"，主人在挂件里填，程序读不到值。密钥、令牌绝不写进代码。
- 要在面板关着时也定时检查并提醒，needs 写 "schedule"，加 schedule: { every: 秒（至少 300）, run(ctx) { notify(标题, 正文) } }。
改 Genmubot 里的东西用 request({ connector: "genmubot", method: "PATCH", path: "/desktop/preferences", body: { themeMode: "dark" } })。能改的只有：{genmubot_changes}。外观的 body 只能带 themeMode（system/dark/light）、colourTheme（主题：teal/ocean/indigo/mulberry/sakura/coral/amber/olive/pine/graphite）、glassMode（质感：flow/solid/clay）、glassTint（0–100）、fontSize（12–18）、uiSize（80–130），只有主人在当前挂件中直接交互同步发出的外观请求才免确认；初始化、定时器和异步回复回调中的外观请求，以及其他修改，每次都要主人确认。开关定时任务的 body 只接受 { enabled: true }（或 false），不能改通知等其他设置。给 Bot 发消息的 body 是 { content, request_id }，request_id 每次用新的（如 String(Date.now())）。
needs 里有东西、读 Genmubot 的数据，或者同时读连接器和公网地址，主人要先在挂件里点允许一次，改了 needs 或 sources 要重新允许。读连接器或密钥数据的挂件，图片和链接只能用代码或数据里原样出现的网址。

保存时服务器会先试跑：数据还没取到、数据源出错、取到数据三种情况各画一遍，再把每个按钮、输入框、开关、画布依次点一遍。哪一步报错或超过 50 毫秒都不保存，返回是哪一步、哪一行。所以读数据一律写成 data.x?.items ?? [] 这样；算得久的（搜索、模拟）用 Date.now() 限时，或拆进 every(16, …) 分几次算。成功会返回 preview，是画出来的零件大纲，看一眼对不对。owner_will_be_asked 是主人要允许的事，告诉用户在挂件里点允许。

内容规则：一切从简，只做用户说了的功能，搜索、筛选、排序、进度条、标签、统计、导出用户没提就不加。工具类先显示结果，添加收进按钮点开的表单，字段只留必需的，第一屏不放一排按钮。只放数据和能操作的东西：不写说明，不解释数据从哪来、怎么用；不写仅供参考、可能不准之类的话；不写面板名，标题栏已经有了。没有数据或出错时用 empty 写一句事实。分组标题用名词，按钮用两到四个字的动词，不用感叹号，不用 emoji。颜色只来自图片、draw 和有含义的 tone：badge 和带颜色的 text 只在状态真的要分辨时用，primary 按钮整个挂件最多一个，危险操作加 tone: danger。要图文并茂：队伍带队标，人物带头像，游戏、影视、商品带封面，公司和应用带 logo，用公网能打开的直链（优先官方和维基媒体），找不到就不放。

示例：
widget({
  sources: { card: { get: "https://api.example.com/card", every: 3600 } },
  view: ({ data, errors }) => errors.card ? empty("读不到账单") : !data.card ? empty("读取中") :
    card({ source: "信用卡 6472", logo: data.card.logo, hero: money(data.card.due), title: `${date(data.card.due_at)} 到期` },
      pairs([["最低还款", money(data.card.min)], ["上次还款", money(data.card.last)]]),
      button("账单", () => open(data.card.url))),
});"#;

pub fn island_guide() -> String {
    ISLAND_GUIDE
        .replace("{genmubot}", &islands::own::guide())
        .replace("{genmubot_changes}", &islands::own::changes())
}

fn ask_user_schema(question_props: Value) -> Value {
    json!({
        "type":"object",
        "required":["questions"],
        "additionalProperties":false,
        "properties":{"questions":{
            "type":"array",
            "minItems":1,
            "items":{
                "type":"object",
                "required":["question","options"],
                "additionalProperties":false,
                "properties":question_props
            }
        }}
    })
}

fn plain_question_properties() -> Value {
    json!({
        "question":{"type":"string"},
        "options":{"type":"array","items":{"type":"string"},"description":"2~5 个简短选项"},
        "multiple":{"type":"boolean","description":"可多选时为 true"}
    })
}

fn cat_ask_user_tool() -> Value {
    tool(
        "ask_user",
        "向用户弹出选项或简短问答卡提问（多个问题合并为一次调用；不可索取密钥或执行终端命令）。",
        ask_user_schema(plain_question_properties()),
    )
}

fn ask_user_tool() -> Value {
    let mut question = plain_question_properties();
    let ask_user = "向用户弹出选择或输入框提问（问题合并为一次调用，勿用纯文本提问或让用户贴密钥）。对没有批准卡片的发送、发布、删除或付款先用它确认；有批准卡的写操作直接提交，不要先用它再问一遍。";
    let secret_desc = if cfg!(windows) {
        "密钥变量名（如 WEATHER_API_KEY，PowerShell 按环境变量读取）；多个密钥放进同一次调用的 questions（勿与普通问题混用），options 传 []，值不进对话。"
    } else {
        "密钥变量名（如 WEATHER_API_KEY）；多个密钥放进同一次调用的 questions（勿与普通问题混用），options 传 []，值不进对话。"
    };
    question["secret"] = json!({"type":"string","description":secret_desc});
    question["secret_fields"] = json!({
        "type":"array","items":{"type":"string"},"minItems":1,"maxItems":crate::vault_templates::MAX_EXTRA_FIELDS,
        "description":"组合凭据须同时给 secret。按接口顺序列出所有必填字段名，保留原拼写，不区分大小写查重。只传名称，不预填值。已有同名组合凭据只列缺项。"
    });
    question["connector"] =
        json!({"type":"string","description":"要请用户连接的服务名；单独问，options 传 []。"});
    question["command"] = json!({"type":"string","description":"需用户本机终端执行的命令；单独提问且 options 传 []，勿与 secret 同用。"});
    question["cwd"] = json!({"type":"string","description":"command 的本机绝对目录"});
    tool("ask_user", ask_user, ask_user_schema(question))
}

/// `team` controls whether workspace collaboration and Space tools are exposed.
#[cfg(test)]
pub fn definitions(computer_use: bool, team: bool, company: bool, widgets: bool) -> Value {
    definitions_with_provider(
        &super::NoopToolProvider,
        computer_use,
        team,
        company,
        widgets,
    )
}

/// Same as `definitions`, including any tools provided by a registered `ToolProvider`.
pub fn definitions_with_provider(
    provider: &dyn super::ToolProvider,
    computer_use: bool,
    team: bool,
    company: bool,
    widgets: bool,
) -> Value {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let mut tools = json!([
        ask_user_tool(),
        tool("send_file", "将工作目录文件（<=25 MB）发到对话供用户直接预览，交付成果文件时用它而非只报路径。", json!({
            "type":"object",
            "required":["path"],
            "additionalProperties":false,
            "properties":{"path":{"type":"string","description":"工作目录内路径"}}
        })),
        tool("connector_list", "列出可用连接器及用法；传 connector 查单个服务（github 含授权仓库，incomplete 表示未列全）。", json!({
            "type":"object", "additionalProperties":false, "properties":{"connector":{"type":"string"}}
        })),
        tool("connector_request", "调用已连接服务的 REST API。读操作直接返回（下载二进制文件需加 save_to）；写操作返回 pending_approval，批准后结果作为新消息送达，勿重复提交。", json!({
            "type":"object",
            "required":["connector","method","path"],
            "additionalProperties":false,
            "properties":{
                "connector":{"type":"string","description":"服务 ID"},
                "method":{"type":"string","enum":["GET","HEAD","POST","PUT","PATCH","DELETE"]},
                "path":{"type":"string","description":"以 / 开头的 API 路径（不含域名与问号）"},
                "query":{"type":"object","description":"查询参数"},
                "body":{"description":"JSON 请求体"},
                "files":{
                    "type":"object",
                    "description":"文件字段映射：{JSON Pointer（如 /content）: 工作目录或附件路径}，服务端按 base64 填入。",
                    "additionalProperties":{"type":"string"}
                },
                "save_to":{"type":"string","description":"仅读请求：将响应字节存到工作目录该路径（<=25 MiB）。"}
            }
        })),
        tool("github_clone", "用已连接 GitHub 克隆仓库到工作目录（默认浅克隆，需完整历史传 full: true）；改代码应克隆后建分支提交并用 github_push 推送。", json!({
            "type":"object",
            "required":["repo"],
            "additionalProperties":false,
            "properties":{
                "repo":{"type":"string","description":"owner/name"},
                "branch":{"type":"string","description":"分支名（默认主分支）"},
                "full":{"type":"boolean","description":"克隆完整历史与分支"}
            }
        })),
        tool("github_push", "推送 github_clone 仓库的非默认分支（不强推），传 title 则顺带建 PR；待审批结果将作为新消息返回，勿重复提交。", json!({
            "type":"object",
            "required":["path","branch"],
            "additionalProperties":false,
            "properties":{
                "path":{"type":"string","description":"github_clone 返回的 path"},
                "branch":{"type":"string","description":"本地与远端分支名"},
                "title":{"type":"string","description":"PR 标题（可选）"},
                "body":{"type":"string","description":"PR 说明"},
                "draft":{"type":"boolean","description":"草稿 PR"}
            }
        })),
        tool("connector_tools", "列出官方 MCP 连接器的工具列表；工具过多时先返回简介，传 tools 取指定工具完整参数。", json!({
            "type":"object",
            "required":["connector"],
            "additionalProperties":false,
            "properties":{
                "connector":{"type":"string","description":"服务 ID"},
                "tools":{"type":"array","items":{"type":"string"},"description":"指定获取完整定义的工具名"},
                "cursor":{"type":"string","description":"翻页 next_cursor；超长定义需拼接 definition_fragment。"}
            }
        })),
        tool("connector_call", "调用官方 MCP 连接器工具。只读工具直接返回；写操作返回 pending_approval，批准后结果作为新消息送达，勿重复提交。", json!({
            "type":"object",
            "required":["connector","tool"],
            "additionalProperties":false,
            "properties":{
                "connector":{"type":"string","description":"服务 ID"},
                "tool":{"type":"string","description":"工具名"},
                "arguments":{"type":"object","description":"工具参数"}
            }
        })),
        tool("task_plan", "复杂多步任务需要展示进度时，用它展示并更新完整步骤清单（同一时间仅一步 in_progress，全部完成后标为 completed）。", json!({
            "type":"object",
            "required":["steps"],
            "additionalProperties":false,
            "properties":{"steps":{
                "type":"array",
                "minItems":1,
                "maxItems":12,
                "items":{
                    "type":"object",
                    "required":["text","status"],
                    "additionalProperties":false,
                    "properties":{
                        "text":{"type":"string","description":"步骤简述"},
                        "status":{"type":"string","enum":["pending","in_progress","completed"]}
                    }
                }
            }}
        })),
        tool("memory_share", "向所有 Bot 共享的用户长期偏好或信息追加一句短记录（仅本 Bot 相关的写 MEMORY.md）。", json!({
            "type":"object",
            "required":["text"],
            "additionalProperties":false,
            "properties":{"text":{"type":"string"}}
        })),
        tool("chat_search", "按词或短语检索用户过往对话（含其他分页与 Bot）；涉及历史上下文先搜再答。", json!({
            "type":"object",
            "required":["query"],
            "additionalProperties":false,
            "properties":{"query":{"type":"string","description":"检索词或短语"}}
        })),
        tool("shared_skill_read", "按名称读取共享技能完整步骤（共享技能被折叠为目录时，执行前先调用）。", json!({
            "type":"object",
            "required":["name"],
            "additionalProperties":false,
            "properties":{"name":{"type":"string","description":"共享技能名称"}}
        })),
        tool("routine_list", "列出本 Bot 的定时任务。", empty.clone()),
        tool("routine_create","新建定时或触发任务：周期填本机时区五段 cron（schedule），单次填 at，监听资料变更填 watch。", json!({
            "type":"object",
            "required":["name","prompt"],
            "additionalProperties":false,
            "properties":{
                "name":{"type":"string","description":"简短名称"},
                "schedule":{"type":"string"},
                "at":{"type":"string","description":"单次运行本机时间 YYYY-MM-DD HH:MM"},
                "watch":{"type":"string","description":"监听变更的我的资料相对路径"},
                "prompt":{"type":"string","description":"触发时发给自己的独立完整指令"},
                "quiet":{"type":"boolean","description":"有变化才通知用户"}
            }
        })),
        tool("routine_delete", "删除定时任务。", json!({
            "type":"object",
            "required":["id"],
            "additionalProperties":false,
            "properties":{"id":{"type":"string"}}
        })),
        tool("island_guide", "读取交互回复卡和挂件开发指南（零件、图标、棋类、ctx、数据源、读写接口与规则）；新建或改挂件代码前先调一次。", empty.clone()),
        tool("island_list", "列出本 Bot 的挂件。", empty),
        tool("island_read", "读取挂件代码与已存数据（修改前先读；也可读用户 @ 的其他 Bot 挂件）。", json!({
            "type":"object",
            "required":["id"],
            "additionalProperties":false,
            "properties":{"id":{"type":"string"}}
        })),
        tool("island_save", "新建或修改挂件。首次写或改代码前先调 island_guide；仅改数据（ctx.kept）请用 island_patch_data。", json!({
            "type":"object",
            "required":["name","code"],
            "additionalProperties":false,
            "properties":{
                "id":{"type":"string","description":"已有挂件 ID（新建不传）"},
                "name":{"type":"string","description":"显示短名（<=24 字）"},
                "code":{"type":"string","description":"调用 widget({...}) 的完整 JS 程序"}
            }
        })),
        tool("island_patch_data", "更新挂件保存的数据（ctx.kept），不改代码也不重置授权。", json!({
            "type":"object",
            "required":["id","patch"],
            "additionalProperties":false,
            "properties":{
                "id":{"type":"string","description":"挂件 ID"},
                "patch":{"type":"object","description":"要写入或更新的顶层键值"},
                "replace":{"type":"boolean","description":"true 整体替换，默认 false 合并"}
            }
        })),
        tool("island_delete", "删除挂件（仅用户明确要求时用）。", json!({
            "type":"object",
            "required":["id"],
            "additionalProperties":false,
            "properties":{"id":{"type":"string"}}
        }))
    ]);
    let list = tools.as_array_mut().expect("A tool list");
    if !widgets {
        list.retain(|tool| !tool["name"].as_str().is_some_and(super::widget_tool));
    }
    if team {
        list.extend(space_tools(company));
        if company {
            list.extend(provider.definitions());
        }
        list.push(tool(
            "bot_list",
            "列出可派活的其他 Bot（名字、专长、模型与忙闲状态）。",
            json!({"type":"object","properties":{},"additionalProperties":false}),
        ));
        list.push(tool("bot_ask", "派独立子任务给另一位 Bot 异步执行（它看不到当前对话，task 需写完整；结果作为新消息回传，勿重复派）。", json!({
            "type":"object",
            "required":["bot","task"],
            "additionalProperties":false,
            "properties":{
                "bot":{"type":"string","description":"bot_list 中的名字"},
                "task":{"type":"string","description":"完整任务说明"}
            }
        })));
        list.push(tool("background_start", "将耗时数分钟以上的任务交后台异步执行（上限 3 件，task 写完整；完成后作为新消息回传，勿重复提交）。", json!({
            "type":"object",
            "required":["task","title"],
            "additionalProperties":false,
            "properties":{
                "task":{"type":"string","description":"完整任务说明"},
                "title":{"type":"string","description":"后台卡片短标题"}
            }
        })));
        list.push(tool(
            "background_add",
            "向当前对话进行中的后台任务补充或修改要求（保留已有改动继续做）。",
            json!({
                "type":"object",
                "required":["title","message"],
                "additionalProperties":false,
                "properties":{
                    "title":{"type":"string","description":"后台卡片标题"},
                    "message":{"type":"string","description":"补充或修改内容"}
                }
            }),
        ));
        list.push(tool(
            "background_stop",
            "停止当前对话指定的后台任务（未指明哪件时先问用户）。",
            json!({
                "type":"object",
                "required":["title"],
                "additionalProperties":false,
                "properties":{"title":{"type":"string","description":"后台卡片标题"}}
            }),
        ));
    }
    if computer_use {
        list.extend(computer::definitions());
    }
    tools
}
/// The paths are relative to the selected space. Older workbenches only have personal storage.
fn space_tools(company: bool) -> [Value; 7] {
    let path = json!({"type":"string","description":"空间相对路径"});
    let mut tools = [
        tool("space_list", "列出空间目录（根传 \"\"，Bot 成果物在 `bots/<Bot id>/outputs/…`，folder_notes 的 AGENTS.md 仅作格式参考）。提及文件写 [名字](<genmubot-space:mine/路径>)。", json!({
            "type":"object",
            "additionalProperties":false,
            "properties":{"path":path}
        })),
        tool("space_search", "按文件名或内容检索资料空间。", json!({
            "type":"object",
            "required":["query"],
            "additionalProperties":false,
            "properties":{"query":{"type":"string","description":"检索词"}}
        })),
        tool("space_read", "读取空间文档、多维表格或二进制文件信息与本机路径。", json!({
            "type":"object",
            "required":["path"],
            "additionalProperties":false,
            "properties":{"path":path}
        })),
        tool("space_write", "新建或差异合并 `.md` 文档（改前先 space_read；改其他 Bot 成果物前先同步其记忆）。", json!({
            "type":"object",
            "required":["path","text"],
            "additionalProperties":false,
            "properties":{"path":path,"text":{"type":"string"}}
        })),
        tool("table_edit", "新建或编辑 `.table` 表格（改前先 space_read；select/multi 传 options，link 传同目录表名与行 id 数组，null 清空）。", json!({
            "type":"object",
            "required":["path"],
            "additionalProperties":false,
            "properties":{
                "path":path,
                "fields":{"type":"array","items":{"type":"object","required":["name"],"additionalProperties":false,"properties":{
                    "name":{"type":"string"},
                    "type":{"type":"string","enum":["text","number","select","multi","date","check","person","file","link"]},
                    "options":{"type":"array","items":{"type":"string"}}
                }}},
                "add":{"type":"array","items":{"type":"object"}},
                "update":{"type":"array","items":{"type":"object","required":["id","values"],"additionalProperties":false,"properties":{
                    "id":{"type":"string"},
                    "values":{"type":"object"}
                }}},
                "delete":{"type":"array","items":{"type":"string"}}
            }
        })),
        tool("space_delete", "将空间文件或文件夹移入回收站（仅用户明确要求时用）。", json!({
            "type":"object",
            "required":["path"],
            "additionalProperties":false,
            "properties":{"path":path}
        })),
        tool("space_move", "移动或重命名空间文件或文件夹（to 或 name 至少传一）。", json!({
            "type":"object",
            "required":["path"],
            "additionalProperties":false,
            "properties":{"path":path,"to":{"type":"string"},"name":{"type":"string"}}
        })),
    ];
    if company {
        for tool in &mut tools {
            describe_company_scope(tool);
        }
    }
    tools
}

pub fn describe_company_space_tools(tools: &mut Value, write: bool) {
    for tool in tools.as_array_mut().expect("A tool list") {
        if tool["name"].as_str().is_some_and(super::space_tool)
            && (write
                || matches!(
                    tool["name"].as_str(),
                    Some("space_list" | "space_read" | "space_search")
                ))
        {
            describe_company_scope(tool);
        }
    }
}

fn describe_company_scope(tool: &mut Value) {
    let mut description =
        "company 为公司空间（链接写 [名字](<genmubot-space:company/路径>)）。".to_owned();
    if matches!(
        tool["name"].as_str(),
        Some("space_write" | "table_edit" | "space_delete" | "space_move")
    ) {
        description.push_str("写返回 pending_approval 时等审批回传，勿重复提交。");
    }
    tool["inputSchema"]["properties"]["scope"] = json!({
        "type":"string", "enum":["personal","company"], "default":"personal",
        "description": description
    });
}

/// The cat's alone: lets it read specific sections of the Genmubot manual on demand.
pub fn lookup_manual() -> Value {
    tool(
        cat::MANUAL_TOOL,
        "按小节名或关键词查阅 Genmubot 操作手册详情；回答具体功能、设置、快捷键或排障前先查。",
        json!({
            "type": "object",
            "required": ["topic"],
            "additionalProperties": false,
            "properties": {
                "topic": {
                    "type": "string",
                    "maxLength": 120,
                    "description": "手册小节名或中文关键词（如「定时任务」「撤回改动」）"
                }
            }
        }),
    )
}

/// The slim toolset given to the cat: manual lookup, bug reporting, and structured questions only.
pub fn cat_definitions() -> Value {
    json!([cat_ask_user_tool(), lookup_manual(), report_problem()])
}

/// The cat's alone: `definitions` is every bot's list, and no other bot may file a report.
pub fn report_problem() -> Value {
    let text =
        |description: &str| json!({"type":"string","maxLength":1500,"description":description});
    tool(report::TOOL, "生成 Genmubot 故障报告卡供用户点「发送」提交（勿含聊天原文、文件内容、密钥或个人信息；再次调用可更新卡片）。", json!({
        "type":"object",
        "required":["summary"],
        "additionalProperties":false,
        "properties":{
            "summary":{"type":"string","maxLength":200,"description":"一句话故障概述"},
            "steps":text("复现步骤"),
            "expected":text("预期表现"),
            "actual":text("实际表现"),
            "error":text("报错原文（可选）")
        }
    }))
}
