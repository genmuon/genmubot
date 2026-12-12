//! Money display from the owner profile rates, used by usage and billing views.
use crate::model::State;

pub(super) fn count(value: u64) -> String {
    grouped(&value.to_string())
}

pub fn grouped(value: &str) -> String {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let mut result = String::new();
    for (i, ch) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    if !fraction.is_empty() {
        result.push('.');
        result.push_str(fraction);
    }
    result
}

pub fn minor_amount(amount: i64, cash: &str) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let amount = amount.unsigned_abs();
    let (symbol, amount) = match cash {
        "JPY" => ("¥", amount.to_string()),
        _ => {
            let symbol = match cash {
                "USD" => "$",
                "EUR" => "€",
                _ => "¥",
            };
            let major = amount / 100;
            let minor = amount % 100;
            let number = if minor == 0 {
                major.to_string()
            } else {
                format!("{major}.{minor:02}")
            };
            (symbol, number)
        }
    };
    format!("{sign}{symbol}{}", grouped(&amount))
}

pub fn compact(value: f64) -> String {
    let mut amount = value;
    for suffix in ["", "K", "M", "B", "T"] {
        if amount < 999.95 || suffix == "T" {
            let rounded = format!("{amount:.1}");
            return format!("{}{suffix}", rounded.strip_suffix(".0").unwrap_or(&rounded));
        }
        amount /= 1000.0;
    }
    unreachable!()
}

pub(super) struct Currency<'a> {
    code: &'a str,
    usd_rate: f64,
}

impl<'a> Currency<'a> {
    pub(super) fn new(state: &'a State) -> Self {
        let code = state.boot["currency"]
            .as_str()
            .filter(|code| matches!(*code, "USD" | "JPY" | "CNY"))
            .unwrap_or("USD");
        let rates = &state.boot["rates"];
        let read = |id: &str| {
            rates[id]
                .as_f64()
                .filter(|value| value.is_finite() && *value > 0.0)
        };
        let usd = read("USD");
        let jpy = read("JPY");
        let cny = read("CNY");
        let (usd, jpy, cny) = match (usd, jpy, cny) {
            (Some(usd), Some(jpy), Some(cny)) => (usd, jpy, cny),
            _ => (1.0, 155.0, 7.0),
        };
        let selected = match code {
            "JPY" => jpy,
            "CNY" => cny,
            _ => usd,
        };
        Self {
            code,
            usd_rate: selected / usd,
        }
    }

    pub(super) fn code(&self) -> &'a str {
        self.code
    }

    pub(super) fn usd_to_local(&self, usd: f64) -> f64 {
        usd * self.usd_rate
    }

    pub(super) fn local_to_usd(&self, local: f64) -> f64 {
        local / self.usd_rate
    }

    pub(super) fn amount(&self, usd: f64, digits: usize) -> String {
        self.format_amount(usd * self.usd_rate, digits)
    }

    fn format_amount(&self, value: f64, digits: usize) -> String {
        let digits = if self.code == "JPY" { 0 } else { digits };
        let scale = 10_f64.powi(digits as i32);
        let amount = (value * scale).round() / scale;
        let sign = if amount < 0.0 { "-" } else { "" };
        format!(
            "{sign}{}{}",
            self.symbol(),
            grouped(&format!("{:.*}", digits, amount.abs()))
        )
    }

    pub(super) fn brief(&self, usd: f64) -> String {
        if usd >= 100.0 || usd == 0.0 {
            format!("{}{}", self.symbol(), compact(usd * self.usd_rate))
        } else {
            self.amount(usd, 2)
        }
    }

    pub(super) fn symbol(&self) -> &str {
        if self.code == "USD" { "$" } else { "¥" }
    }
}
