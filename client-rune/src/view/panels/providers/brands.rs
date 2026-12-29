//! Bundled color marks where the brand supplies one. See assets/provider-logos for sources.
//! The monochrome glyphs come from Simple Icons, Lobe Icons, or the brands' own sites.
use rune::{El, Icon, SurfaceFit, el, icon};
use rune_kit::Kit;

use super::super::connections::brands::png_pixels;

macro_rules! png {
    ($name:literal) => {{
        (
            concat!("model-provider/", $name),
            include_bytes!(concat!("../../../../assets/provider-logos/", $name, ".png"))
                as &'static [u8],
        )
    }};
}

fn color_image(id: &str, dark: bool) -> Option<(&'static str, &'static [u8])> {
    Some(match (id, dark) {
        ("antigravity", _) => png!("antigravity"),
        ("google", _) => (
            "model-provider/google",
            include_bytes!("../../../onboarding/google.png") as &'static [u8],
        ),
        ("openrouter", true) => png!("openrouter-dark"),
        ("openrouter", false) => png!("openrouter"),
        ("deepseek", _) => png!("deepseek"),
        ("moonshot", true) => png!("kimi-dark"),
        ("moonshot", false) => png!("kimi"),
        ("dashscope", _) => png!("qwen"),
        ("ark", _) => png!("doubao"),
        ("minimax", _) => png!("minimax"),
        ("siliconflow", _) => png!("siliconflow"),
        _ => return None,
    })
}

static CHATGPT: Icon = Icon {
    name: "brand-chatgpt",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z"/>"#,
};
pub static CLAUDE: Icon = Icon {
    name: "brand-claude",
    view: 24.0,
    body: r#"<path fill="currentColor" d="m4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z"/>"#,
};
pub static CURSOR: Icon = Icon {
    name: "brand-cursor",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M11.503.131 1.891 5.678a.84.84 0 0 0-.42.726v11.188c0 .3.162.575.42.724l9.609 5.55a1 1 0 0 0 .998 0l9.61-5.55a.84.84 0 0 0 .42-.724V6.404a.84.84 0 0 0-.42-.726L12.497.131a1.01 1.01 0 0 0-.996 0M2.657 6.338h18.55c.263 0 .43.287.297.515L12.23 22.918c-.062.107-.229.064-.229-.06V12.335a.59.59 0 0 0-.295-.51l-9.11-5.257c-.109-.063-.064-.23.061-.23"/>"#,
};
/// Antigravity's Gemini quota pool, on the screen edge's rings.
pub static GEMINI: Icon = Icon {
    name: "brand-gemini",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81"/>"#,
};
pub static OPENCODE: Icon = Icon {
    name: "brand-opencode",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M22 24H2V0h20zM17 4.8H7v14.4h10z"/>"#,
};
pub static V_ANTHROPIC: Icon = Icon {
    name: "vendor-anthropic",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M17.3041 3.541h-3.6718l6.696 16.918H24Zm-10.6082 0L0 20.459h3.7442l1.3693-3.5527h7.0052l1.3693 3.5528h3.7442L10.5363 3.5409Zm-.3712 10.2232 2.2914-5.9456 2.2914 5.9456Z"/>"#,
};
pub static V_XAI: Icon = Icon {
    name: "vendor-xai",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M14.234 10.162 22.977 0h-2.072l-7.591 8.824L7.251 0H.258l9.168 13.343L.258 24H2.33l8.016-9.318L16.749 24h6.993zm-2.837 3.299-.929-1.329L3.076 1.56h3.182l5.965 8.532.929 1.329 7.754 11.09h-3.182z"/>"#,
};
pub static V_ZAI: Icon = Icon {
    name: "vendor-zai",
    view: 24.0,
    body: r#"<path fill="currentColor" fill-rule="evenodd" d="M12.105 2L9.927 4.953H.653L2.83 2h9.276zM23.254 19.048L21.078 22h-9.242l2.174-2.952h9.244zM24 2L9.264 22H0L14.736 2H24z"/>"#,
};
pub static V_OLLAMA: Icon = Icon {
    name: "vendor-ollama",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M7.75 1.5c-.97 0-1.75.88-1.75 2v4.35C4.55 8.85 3.6 10.55 3.6 12.5c0 2.04 1.05 3.84 2.65 4.88v2.87c0 1.24 1.01 2.25 2.25 2.25h7c1.24 0 2.25-1.01 2.25-2.25v-2.87c1.6-1.04 2.65-2.84 2.65-4.88 0-1.95-.95-3.65-2.4-4.65V3.5c0-1.12-.78-2-1.75-2s-1.75.88-1.75 2v3.18a8.4 8.4 0 0 0-5 0V3.5c0-1.12-.78-2-1.75-2Zm0 2c.14 0 .25.22.25.5v3.63l.64-.16a6.4 6.4 0 0 1 6.72 0l.64.16V4c0-.28.11-.5.25-.5s.25.22.25.5v4.62l.48.27c1.18.67 1.92 1.94 1.92 3.61 0 1.62-.83 3.04-2.16 3.74l-.49.26v3.75c0 .41-.34.75-.75.75h-7a.75.75 0 0 1-.75-.75V16.5l-.49-.26c-1.33-.7-2.16-2.12-2.16-3.74 0-1.67.74-2.94 1.92-3.61l.48-.27V4c0-.28.11-.5.25-.5ZM9.25 11a1.25 1.25 0 1 0 0 2.5 1.25 1.25 0 0 0 0-2.5Zm5.5 0a1.25 1.25 0 1 0 0 2.5 1.25 1.25 0 0 0 0-2.5Zm-4.25 4.25a.75.75 0 0 0 0 1.5h3a.75.75 0 0 0 0-1.5h-3Z"/>"#,
};
pub static V_LMSTUDIO: Icon = Icon {
    name: "vendor-lmstudio",
    view: 24.0,
    body: r#"<path fill="currentColor" d="M4 3a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2V5a2 2 0 0 0-2-2H4Zm0 2h16v14H4V5Zm2.5 3.25V16h4.75v-1.75h-3V8.25H6.5Zm6 0V16h1.65v-4.9l1.35 3.15h1l1.35-3.15V16h1.65V8.25h-1.85l-1.65 3.85-1.65-3.85H12.5Z"/>"#,
};
pub fn mark(id: &str, k: &Kit) -> El {
    mark_at(id, k, 16.0)
}

/// The mark on its tile.
pub(crate) fn tile(id: &str, size: f32, k: &Kit) -> El {
    crate::theme::mark_tile(k, size, mark_at(id, k, crate::theme::mark_tile_glyph(size)))
}

/// The same mark at `size` points.
pub fn mark_at(id: &str, k: &Kit, size: f32) -> El {
    if let Some((name, bytes)) = color_image(id, k.dark)
        && let Some(pixels) = png_pixels(name, bytes)
    {
        return el()
            .size(size, size)
            .pixels_fit(&pixels, SurfaceFit::Fit)
            .a11y_hidden();
    }
    match id {
        "codex" | "openai" => icon(&CHATGPT, size).color(k.c.text_base),
        "claude" => icon(&CLAUDE, size).color(crate::theme::parse("#d97757").unwrap()),
        "cursor" => icon(&CURSOR, size).color(k.c.text_base),
        "gemini" | "google" | "vertex" => {
            icon(&GEMINI, size).color(crate::theme::parse("#4285F4").unwrap())
        }
        "opencode" | "opencode-console" => icon(&OPENCODE, size).color(k.c.text_base),
        "anthropic" => icon(&V_ANTHROPIC, size).color(k.c.text_base),
        "xai" => icon(&V_XAI, size).color(k.c.text_base),
        "zhipu" => icon(&V_ZAI, size).color(k.c.text_base),
        "ollama" => icon(&V_OLLAMA, size).color(k.c.text_base),
        "lmstudio" => icon(&V_LMSTUDIO, size).color(k.c.text_base),
        _ => icon(&crate::view::panels::icons::SERVER, size).color(k.c.icon_base),
    }
}
