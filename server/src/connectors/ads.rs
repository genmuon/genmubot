//! A limited connection exposes only typed reads and a separate, single-use campaign card.
//! The Bot never chooses a URL, tool name, field list or query.
pub(crate) mod campaign;
use super::{google_ads, Hub, Request};
use crate::bot_resources::{Choice, Target, ADS, META, X};
use crate::App;
use chrono::{Datelike, Days, NaiveDate, TimeZone};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

const FAILED: &str =
    "无法核实广告账户、报表或工具参数，请检查连接和账户权限。不能将缺失数据当作零。";
const PARTIAL: &str = "平台返回的广告数据不完整，请缩短报表时间或重新验证连接。";

pub fn login(a: &App, hub: &Hub, source: &str) -> Result<(Option<String>, String), String> {
    if !a.hooks.policy().connector_allowed(a, source) || !hub.is_connected(a, source) {
        return Err(FAILED.into());
    }
    hub.store.with_entry(source, |entry| {
        let entry = entry.ok_or(FAILED)?;
        Ok((
            entry.account.clone(),
            entry.verified_at.clone().ok_or(FAILED)?,
        ))
    })
}

pub(crate) fn account_id(source: &str, id: &str) -> bool {
    if id.is_empty() || id.len() > 40 {
        return false;
    }
    match source {
        META => id.bytes().all(|c| c.is_ascii_digit()),
        X => id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        ADS => crate::bot_resources::customer(id),
        _ => false,
    }
}

fn id(v: &Value) -> Result<String, String> {
    if let Some(n) = v.as_u64() {
        return Ok(n.to_string());
    }
    v.as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(FAILED.into())
}

fn owner_id(source: &str, value: &Value) -> Result<String, String> {
    let raw = id(value)?;
    let s = if source == META {
        raw.strip_prefix("act_").unwrap_or(&raw)
    } else {
        &raw
    };
    account_id(source, s)
        .then(|| s.to_owned())
        .ok_or(FAILED.into())
}

fn string(v: &Value) -> Result<&str, String> {
    v.as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .ok_or_else(|| FAILED.to_owned())
}

fn field<'a>(row: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter()
        .find_map(|k| row.get(*k).filter(|v| !v.is_null()))
        .unwrap_or(&Value::Null)
}

fn number(v: &Value) -> Result<u64, String> {
    id(v)?.parse().map_err(|_| FAILED.into())
}

// Parse decimal money without rounding through a binary floating point multiply.
fn micros(raw: &str) -> Result<u64, String> {
    let (whole, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    if whole.is_empty()
        || fraction.len() > 6
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(FAILED.into());
    }
    format!("{whole}{fraction:0<6}")
        .parse()
        .map_err(|_| FAILED.into())
}

fn currency(value: &Value) -> Result<&str, String> {
    string(value).and_then(|s| {
        if s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()) {
            Ok(s)
        } else {
            Err(FAILED.into())
        }
    })
}

fn payload(mut result: Value) -> Result<Value, String> {
    if result["isError"] == true || !result["error"].is_null() {
        return Err(FAILED.into());
    }
    let data = if !result["structuredContent"].is_null() {
        result["structuredContent"].take()
    } else {
        // Some servers wrap a single complete JSON document in an MCP text block.
        // Never select a fragment from prose, or use it to supplement structured data.
        let content = result["content"].as_array().ok_or(FAILED)?;
        if content.len() != 1 || content[0]["type"] != "text" {
            return Err(FAILED.into());
        }
        serde_json::from_str(content[0]["text"].as_str().ok_or(FAILED)?).map_err(|_| FAILED)?
    };
    if !(data.is_array() || data.is_object())
        || !data["error"].is_null()
        || data["success"] == false
        || data["errors"].as_array().is_some_and(|e| !e.is_empty())
        || data["truncated"] == true
    {
        return Err(FAILED.into());
    }
    Ok(data)
}

fn shape(schema: &Value, value: &mut Value) -> Result<(), String> {
    if let Some(options) = schema["anyOf"].as_array() {
        for option in options {
            let mut candidate = value.clone();
            if shape(option, &mut candidate).is_ok() {
                *value = candidate;
                return Ok(());
            }
        }
        return Err(FAILED.into());
    }
    match schema["type"].as_str() {
        Some("string") if value.is_string() => {}
        Some("string") if value.is_u64() => *value = Value::String(value.to_string()),
        Some("string") if value.is_array() => {
            let items = value
                .as_array()
                .unwrap()
                .iter()
                .map(string)
                .collect::<Result<Vec<_>, _>>()?;
            if items.iter().any(|s| s.contains(',')) {
                return Err(FAILED.into());
            }
            *value = Value::String(items.join(","));
        }
        Some("integer" | "number") if value.as_u64().is_some() => {}
        Some("integer" | "number") if value.is_string() => *value = number(value)?.into(),
        Some("boolean") if value.is_boolean() => {}
        Some("object") if value.is_object() => {}
        Some("array") if value.is_array() => {
            if let Some(item) = schema.get("items") {
                for entry in value.as_array_mut().unwrap() {
                    shape(item, entry)?;
                }
            }
        }
        _ => return Err(FAILED.into()),
    }
    if schema["enum"]
        .as_array()
        .is_some_and(|items| !items.contains(value))
    {
        return Err(FAILED.into());
    }
    Ok(())
}

fn contract<'a>(catalog: &'a [Value], name: &str, read: bool) -> Result<&'a Value, String> {
    let mut candidates = catalog.iter().filter(|t| t["name"] == name);
    let tool = candidates.next().ok_or(FAILED)?;
    if candidates.next().is_some()
        || (tool["annotations"]["readOnlyHint"] == true) != read
        || tool["inputSchema"]["type"] != "object"
    {
        return Err(FAILED.into());
    }
    Ok(&tool["inputSchema"])
}

fn arguments(schema: &Value, mut args: Value) -> Result<Value, String> {
    let props = schema["properties"].as_object().ok_or(FAILED)?;
    if let Some(required) = schema.get("required") {
        for key in required.as_array().ok_or(FAILED)? {
            if args.get(string(key)?).is_none() {
                return Err(FAILED.into());
            }
        }
    }
    for (key, value) in args.as_object_mut().ok_or(FAILED)? {
        shape(props.get(key).ok_or(FAILED)?, value)?;
    }
    Ok(args)
}

struct Session<'a> {
    app: &'a App,
    hub: &'a Hub,
    source: &'a str,
    catalog: super::ToolCatalog,
    login: (Option<String>, String),
}

impl<'a> Session<'a> {
    async fn open(app: &'a App, hub: &'a Hub, source: &'a str) -> Result<Self, String> {
        if !matches!(source, META | X) {
            return Err(FAILED.into());
        }
        let login = login(app, hub, source)?;
        let catalog = hub.tool_catalog(app, source).await.map_err(|_| FAILED)?;
        Ok(Self {
            app,
            hub,
            source,
            catalog,
            login,
        })
    }

    fn current(&self) -> Result<(), String> {
        if login(self.app, self.hub, self.source)? != self.login {
            return Err(FAILED.into());
        }
        Ok(())
    }

    fn request(&self, name: &str, args: Value, read: bool) -> Result<Request, String> {
        let schema = contract(&self.catalog, name, read)?;
        Ok(Request {
            connector: self.source.into(),
            method: "TOOL".into(),
            path: format!("/{name}"),
            query: Default::default(),
            body: Some(arguments(schema, args)?),
        })
    }

    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        self.current()?;
        let request = self.request(name, args, true)?;
        let result = self
            .hub
            .call_tool(self.app, &request)
            .await
            .map_err(|_| FAILED)?;
        self.current()?;
        payload(result)
    }

    async fn pages(
        &self,
        name: &str,
        mut args: Value,
        keys: &[&str],
    ) -> Result<Vec<Value>, String> {
        let mut rows = Vec::new();
        let mut cursors = HashSet::new();
        for _ in 0..10 {
            let page = self.call(name, args.clone()).await?;
            let list = if page.is_array() {
                &page
            } else {
                field(&page, keys)
            };
            let items = list.as_array().ok_or(FAILED)?;
            if rows.len() + items.len() > 10000 {
                return Err(PARTIAL.into());
            }
            rows.extend(items.iter().cloned());
            let cursor = field(&page, &["next_cursor", "nextCursor"]);
            if cursor.is_null() || cursor == "" || cursor == "0" || cursor == 0 {
                if page["has_more"] == true
                    || !page["paging"]["next"].is_null()
                    || page["incomplete"] == true
                    || page["total_count"]
                        .as_u64()
                        .is_some_and(|total| total > rows.len() as u64)
                {
                    return Err(PARTIAL.into());
                }
                return Ok(rows);
            }
            let cursor = string(cursor)?;
            if !cursors.insert(cursor.to_owned()) {
                return Err(PARTIAL.into());
            }
            args["cursor"] = cursor.into();
        }
        Err(PARTIAL.into())
    }

    async fn accounts(&self) -> Result<BTreeMap<String, Value>, String> {
        let name = if self.source == META {
            "ads_get_ad_accounts"
        } else {
            "list_ads_accounts"
        };
        let rows = self
            .pages(name, json!({}), &["accounts", "ad_accounts", "data"])
            .await?;
        let mut accounts = BTreeMap::new();
        for row in rows {
            if row["is_queryable"] == false
                || row["is_ads_mcp_enabled"] == false
                || row["deleted"] == true
            {
                continue;
            }
            let key = owner_id(
                self.source,
                field(&row, &["ad_account_id", "account_id", "id"]),
            )?;
            if ["ad_account_id", "account_id", "id"]
                .iter()
                .any(|k| !row[k].is_null() && owner_id(self.source, &row[k]).as_ref() != Ok(&key))
            {
                return Err(FAILED.into());
            }
            if accounts.insert(key, row).is_some() {
                return Err(FAILED.into());
            }
        }
        Ok(accounts)
    }
}

fn label(row: &Value, id: &str) -> String {
    string(field(row, &["ad_account_name", "name"]))
        .unwrap_or(id)
        .to_owned()
}

pub(crate) async fn accounts(a: &App, hub: &Hub, source: &str) -> Result<Vec<Choice>, String> {
    if source == ADS {
        return google_ads::accounts(a, hub).await;
    }
    let session = Session::open(a, hub, source).await?;
    Ok(session
        .accounts()
        .await?
        .into_iter()
        .map(|(id, row)| Choice {
            name: label(&row, &id),
            target: Target::Account {
                customer_id: id,
                login_customer_id: None,
            },
        })
        .collect())
}

pub(super) fn window(
    now: i64,
    zone: chrono_tz::Tz,
    period: &str,
) -> Result<(NaiveDate, NaiveDate), String> {
    let today = zone
        .timestamp_opt(now, 0)
        .single()
        .ok_or(FAILED)?
        .date_naive();
    let first = today.with_day(1).ok_or(FAILED)?;
    let tomorrow = today.succ_opt().ok_or(FAILED)?;
    Ok(match period {
        "TODAY" => (today, tomorrow),
        "YESTERDAY" => (today.pred_opt().ok_or(FAILED)?, today),
        "LAST_7_DAYS" => (today - Days::new(7), today),
        "LAST_30_DAYS" => (today - Days::new(30), today),
        "THIS_MONTH" => (first, tomorrow),
        "LAST_MONTH" => (
            first.pred_opt().and_then(|d| d.with_day(1)).ok_or(FAILED)?,
            first,
        ),
        _ => return Err(FAILED.into()),
    })
}

fn midnight(zone: chrono_tz::Tz, day: NaiveDate) -> Result<String, String> {
    let date = day
        .and_hms_opt(0, 0, 0)
        .and_then(|time| zone.from_local_datetime(&time).single())
        .ok_or(FAILED)?;
    Ok(date
        .to_utc()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn owns(source: &str, customer: &str, row: &Value) -> Result<(), String> {
    let mut seen = false;
    for key in ["ad_account_id", "account_id"] {
        if let Some(v) = row.get(key) {
            if owner_id(source, v)? != customer {
                return Err(FAILED.into());
            }
            seen = true;
        }
    }
    if !seen {
        return Err(FAILED.into());
    }
    Ok(())
}

fn entity(source: &str, row: &Value) -> Result<String, String> {
    let key = id(field(row, &["id", "campaign_id"]))?;
    if !account_id(source, &key)
        || row
            .get("campaign_id")
            .is_some_and(|v| id(v).as_ref() != Ok(&key))
    {
        return Err(FAILED.into());
    }
    Ok(key)
}

fn meta_rows(
    rows: &[Value],
    customer: &str,
    campaigns: bool,
    unit: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<Value>, String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for row in rows {
        let date =
            NaiveDate::parse_from_str(string(field(row, &["date_start", "date"]))?, "%Y-%m-%d")
                .map_err(|_| FAILED)?;
        if date < from
            || date >= to
            || row.get("date_stop").is_some_and(|v| v != &date.to_string())
            || row.get("account_currency").is_some_and(|v| v != unit)
        {
            return Err(FAILED.into());
        }
        if campaigns || row.get("account_id").is_some() || row.get("ad_account_id").is_some() {
            owns(META, customer, row)?;
        }
        let spend = &row["spend"];
        let mut item = json!({"date":date.to_string(),"cost_micros":micros(&spend.as_str().map(str::to_owned).unwrap_or_else(||spend.to_string()))?,
            "clicks":number(&row["clicks"])?, "impressions":number(&row["impressions"])?});
        if campaigns {
            item["campaign_id"] = entity(META, row)?.into();
            item["campaign_name"] = string(field(row, &["name", "campaign_name"]))?.into();
        } else if owner_id(META, &row["id"])? != customer {
            return Err(FAILED.into());
        }
        if !seen.insert((date, item["campaign_id"].as_str().map(str::to_owned))) {
            return Err(FAILED.into());
        }
        result.push(item);
    }
    Ok(result)
}

fn stats(
    data: &Value,
    customer: &str,
    campaigns: &[(&String, &String)],
    from: NaiveDate,
    to: NaiveDate,
) -> Result<(Vec<Value>, bool), String> {
    let days = (to - from).num_days() as usize;
    if data["request"]["params"].get("account_id").is_some() {
        owns(X, customer, &data["request"]["params"])?;
    }
    if !data["next_cursor"].is_null()
        || data["has_more"] == true
        || data["time_series_length"]
            .as_u64()
            .is_some_and(|d| d != days as u64)
    {
        return Err(PARTIAL.into());
    }
    let mut pending: BTreeMap<_, _> = campaigns.iter().copied().collect();
    let mut result = Vec::new();
    let mut incomplete = false;
    for row in data["data"].as_array().ok_or(FAILED)? {
        if row.get("account_id").is_some() {
            owns(X, customer, row)?;
        }
        let key = entity(X, row)?;
        let name = pending.remove(&key).ok_or(FAILED)?;
        let values = row["id_data"].as_array().ok_or(FAILED)?;
        if values.is_empty() {
            incomplete = true;
            continue;
        }
        if values.len() != 1 || !values[0]["segment"].is_null() {
            return Err(FAILED.into());
        }
        let metrics = &values[0]["metrics"];
        let mut item = json!({"campaign_id":key,"campaign_name":name});
        for index in 0..days {
            item["date"] = (from + Days::new(index as u64)).to_string().into();
            for (k, label) in [
                ("billed_charge_local_micro", "cost_micros"),
                ("clicks", "clicks"),
                ("impressions", "impressions"),
            ] {
                if metrics[k].is_null() || metrics[k][index].is_null() {
                    item[label] = Value::Null;
                    incomplete = true;
                } else {
                    if metrics[k].as_array().is_none_or(|v| v.len() != days) {
                        return Err(FAILED.into());
                    }
                    item[label] = number(&metrics[k][index])?.into();
                }
            }
            if !item["cost_micros"].is_null()
                || !item["impressions"].is_null()
                || !item["clicks"].is_null()
            {
                result.push(item.clone());
            }
        }
    }
    Ok((result, incomplete || !pending.is_empty()))
}

impl Session<'_> {
    async fn x_report(
        &self,
        customer: &str,
        zone: chrono_tz::Tz,
        mut from: NaiveDate,
        to: NaiveDate,
    ) -> Result<(Vec<Value>, bool), String> {
        let list = self
            .pages(
                "list_campaigns",
                json!({"account_id":customer}),
                &["data", "campaigns"],
            )
            .await?;
        let mut authorized = BTreeMap::new();
        for row in list {
            owns(X, customer, &row)?;
            if authorized
                .insert(entity(X, &row)?, string(&row["name"])?.to_owned())
                .is_some()
            {
                return Err(FAILED.into());
            }
        }
        let mut rows = Vec::new();
        let mut incomplete = authorized.is_empty();
        let campaigns: Vec<_> = authorized.iter().collect();
        if campaigns.len().div_ceil(20) * ((to - from).num_days() as usize).div_ceil(7) > 40 {
            return Err(PARTIAL.into());
        }
        while from < to {
            let until = to.min(from + Days::new(7));
            for batch in campaigns.chunks(20) {
                let keys: Vec<_> = batch.iter().map(|(k, _)| k).collect();
                let data=self.call("get_account_stats",json!({"account_id":customer,"entity":"CAMPAIGN","entity_ids":keys,
                    "start_time":midnight(zone,from)?,"end_time":midnight(zone,until)?,"granularity":"DAY",
                    "metric_groups":["BILLING","ENGAGEMENT"],"placement":"ALL_ON_TWITTER"})).await?;
                let (items, partial) = stats(&data, customer, batch, from, until)?;
                incomplete |= partial;
                rows.extend(items);
            }
            from = until;
        }
        Ok((rows, incomplete))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    customer_id: Option<String>,
    period: Option<String>,
    #[serde(default)]
    campaigns: bool,
}

pub async fn report(
    a: &App,
    hub: &Hub,
    source: &str,
    targets: &[Target],
    args: Value,
) -> Result<Value, String> {
    if source == ADS {
        return google_ads::report(a, hub, targets, args).await;
    }
    let args: Report = serde_json::from_value(args).map_err(|_| FAILED)?;
    let selected: Vec<_> = targets
        .iter()
        .filter_map(|t| match t {
            Target::Account {
                customer_id,
                login_customer_id: None,
            } => Some(customer_id.as_str()),
            _ => None,
        })
        .collect();
    if selected.is_empty()
        || args
            .customer_id
            .as_deref()
            .is_some_and(|s| !selected.contains(&s))
    {
        return Err(FAILED.into());
    }
    let session = Session::open(a, hub, source).await?;
    let mut accounts = session.accounts().await?;
    accounts.retain(|key, _| selected.contains(&key.as_str()));
    let key = match args.customer_id.as_deref() {
        Some(s) => s,
        None if selected.len() == 1 => selected[0],
        None if !accounts.is_empty() => {
            let choices: Vec<_> = accounts
                .iter()
                .map(|(k, row)| json!({"customer_id":k,"name":label(row,k)}))
                .collect();
            return Ok(
                json!({"choose_customer":choices,"incomplete":choices.len()!=selected.len()}),
            );
        }
        _ => return Err(FAILED.into()),
    };
    let account = accounts.get(key).ok_or(FAILED)?;
    let period = args.period.as_deref().unwrap_or("YESTERDAY");
    let mut zone = field(account, &["timezone_name", "timezone", "time_zone"]).clone();
    let unit = currency(field(account, &["currency", "account_currency"]))?;
    if zone.is_null() && source == META {
        let info=session.pages("ads_get_ad_entities",json!({"ad_account_id":key,"fields":["id","name","timezone_name"],"level":"account"}),&["data","entities","results"]).await?;
        if info.len() != 1 || owner_id(META, &info[0]["id"])? != key {
            return Err(FAILED.into());
        }
        zone = info[0]["timezone_name"].clone();
    }
    let timezone = string(&zone)?
        .parse::<chrono_tz::Tz>()
        .map_err(|_| FAILED)?;
    let (from, to) = window(crate::time_util::now(), timezone, period)?;
    let (rows, incomplete) = if source == META {
        let mut fields = vec!["id", "name", "spend", "clicks", "impressions"];
        if args.campaigns {
            fields.push("account_id");
        }
        let rows=session.pages("ads_get_ad_entities",json!({"ad_account_id":key,"fields":fields,"level":if args.campaigns{"campaign"}else{"account"},
            "time_range":{"since":from.to_string(),"until":to.pred_opt().ok_or(FAILED)?.to_string()},"time_increment":1}),&["data","entities","results"]).await?;
        (
            meta_rows(&rows, key, args.campaigns, unit, from, to)?,
            rows.is_empty() || rows.len() >= 1000,
        )
    } else {
        session.x_report(key, timezone, from, to).await?
    };
    let retrieved_at = crate::time_util::now();
    if window(retrieved_at, timezone, period)? != (from, to) {
        return Err(FAILED.into());
    }
    let incomplete = incomplete
        || rows
            .iter()
            .filter_map(|r| r["date"].as_str())
            .collect::<HashSet<_>>()
            .len()
            != (to - from).num_days() as usize;
    session.current()?;
    let mut result = json!({"source":if source==META{"Meta Ads"}else{"X Ads"},"customer_id":key,"account":{"id":key,"name":label(account,key),"currency":unit,"time_zone":zone},
        "period":period,"rows":rows,"incomplete":incomplete,"retrieved_at":retrieved_at});
    if source == X {
        result["placement"] = "ALL_ON_TWITTER".into();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates_use_the_account_calendar_across_both_clock_changes() {
        let zone: chrono_tz::Tz = "America/New_York".parse().unwrap();
        for (at, hours) in [("2025-03-10T10:00:00Z", 23), ("2025-11-03T10:00:00Z", 25)] {
            let stamp = chrono::DateTime::parse_from_rfc3339(at)
                .unwrap()
                .timestamp();
            let (start, end) = window(stamp, zone, "YESTERDAY").unwrap();
            let stamp = |date| {
                chrono::DateTime::parse_from_rfc3339(&midnight(zone, date).unwrap()).unwrap()
            };
            assert_eq!((stamp(end) - stamp(start)).num_hours(), hours);
        }
    }

    #[test]
    fn no_prose_partial_results_or_extra_fields() {
        for data in [
            json!({"content":[{"type":"text","text":"account 99"}]}),
            json!({"structuredContent":{"truncated":true,"accounts":[]}}),
            json!({"isError":true,"structuredContent":{"accounts":[]}}),
        ] {
            assert!(payload(data).is_err());
        }
        let schema =
            json!({"properties":{"account_id":{"type":"string"}},"required":["account_id"]});
        assert!(arguments(&schema, json!({"other":"123"})).is_err());
        assert!(arguments(&schema, json!({"account_id":"123","raw":1})).is_err());
        assert_eq!(micros("12.0306").unwrap(), 12_030_600);
        for bad in ["-1", "1e3", "1.0000001", "18446744073709551615"] {
            assert!(micros(bad).is_err());
        }
        assert!(owner_id(META, &json!("act_55/66")).is_err());
    }

    #[test]
    fn x_stats_reject_a_foreign_or_repeated_campaign_and_keep_missing_days_unknown() {
        let from = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let to = from + Days::new(2);
        let key = "abc".to_owned();
        let name = "Campaign".to_owned();
        let read = |rows| stats(&json!({"data":rows}), "x01", &[(&key, &name)], from, to);
        let row = json!({"id":"abc","id_data":[{"metrics":{"billed_charge_local_micro":[5100,null],"clicks":[0,1],"impressions":[3,1]}}]});
        let (out, partial) = read(json!([row])).unwrap();
        assert!(partial);
        assert!(out[1]["cost_micros"].is_null());
        assert_eq!(out[0]["clicks"], 0);
        assert!(read(json!([])).unwrap().1);
        assert!(read(json!([row, row])).is_err());
        assert!(read(json!([{"id":"other","id_data":[]}])).is_err());
        assert!(read(json!([{"id":"abc","account_id":"different","id_data":[]}])).is_err());
    }
}
