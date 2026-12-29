//! Re-read the operator's account and the provider's current limits at both ends of approval.
//! The stored request binds the exact operation and the before/after facts shown on the card.
use super::*;
use crate::bot_resources::{allowed, reader, UNAVAILABLE};
use rusqlite::Connection;

pub(crate) const METHOD: &str = "AD_CHANGE";
const CHANGED: &str = "广告登录、活动或预算已变化，请核对后重新提交。";
const INVALID: &str = "请确认唯一的广告账户、活动、币种、时间和每日预算。创建后不能自动启用。";

pub(crate) fn tool(platforms: Vec<&str>) -> Value {
    crate::bot_tools::tool("ads_campaign",
        "查看或逐项申请变更已选账户的广告活动。先 inspect 核对活动、时段、当前预算和币种。金额用账户币种十进制字符串，不用微单位。create 必须有明确目标和时间，只能创建暂停或草稿。Google 创建搜索活动须确认欧盟政治广告声明，Meta 需指定目标，X 创建草稿需先查出资方式，X 预算和时间在广告组上。启用投放只能在另一次明确要求后单独提交。一次只提交一项，平台未确认时先核对，不能重试写入。",
        json!({"type":"object","additionalProperties":false,"required":["source","action"],"properties":{
            "source":{"type":"string","enum":platforms},"action":{"type":"string","enum":["inspect","create","budget","pause","enable"]},
            "customer_id":{"type":"string"},"campaign_id":{"type":"string"},"line_item_id":{"type":"string"},
            "name":{"type":"string"},"currency":{"type":"string"},"daily_budget":{"type":"string"},
            "start":{"type":"string","description":"账户当地 YYYY-MM-DD"},"end":{"type":"string","description":"含当天"},
            "objective":{"type":"string"},"eu_political":{"type":"boolean"},"funding_id":{"type":"string"}
        }}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    source: String,
    action: String,
    customer_id: Option<String>,
    campaign_id: Option<String>,
    line_item_id: Option<String>,
    name: Option<String>,
    currency: Option<String>,
    daily_budget: Option<String>,
    start: Option<String>,
    end: Option<String>,
    objective: Option<String>,
    eu_political: Option<bool>,
    funding_id: Option<String>,
}

fn display(amount: u64) -> String {
    let text = format!("{}.{:06}", amount / 1_000_000, amount % 1_000_000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn meta_unit(unit: &str) -> Result<u64, String> {
    match unit {
        "JPY" | "KRW" | "CLP" | "PYG" | "VND" | "ISK" => Ok(1_000_000),
        "USD" | "EUR" | "CNY" | "GBP" | "CAD" | "HKD" | "AUD" | "BRL" | "SGD" | "INR" | "NZD"
        | "TWD" | "MXN" | "CHF" | "THB" | "MYR" | "PHP" | "PLN" | "NOK" | "DKK" | "SEK" | "TRY" => {
            Ok(10_000)
        }
        _ => Err("该币种的广告预算单位尚未核实。".into()),
    }
}

impl Change {
    fn validate(&self) -> Result<(), String> {
        if !crate::bot_resources::ads(&self.source)
            || !matches!(
                self.action.as_str(),
                "inspect" | "create" | "budget" | "pause" | "enable"
            )
            || self
                .customer_id
                .as_deref()
                .is_some_and(|id| !account_id(&self.source, id))
            || self.campaign_id.as_deref().is_some_and(|id| {
                id.len() > 24
                    || if self.source == X {
                        !account_id(X, id)
                    } else {
                        !account_id(META, id)
                    }
            })
            || self.line_item_id.as_deref().is_some_and(|id| {
                self.source != X || !account_id(X, id) || self.campaign_id.is_none()
            })
            || self
                .funding_id
                .as_deref()
                .is_some_and(|id| self.source != X || !account_id(X, id))
            || self.objective.is_some() && self.source != META
            || self.eu_political.is_some() && self.source != ADS
        {
            return Err(INVALID.into());
        }
        if self.action == "create" {
            if self.campaign_id.is_some()
                || self.name.as_deref().is_none_or(|s| {
                    s.trim().is_empty() || s.len() > 120 || s.chars().any(char::is_control)
                })
                || (self.source == X
                    && (self.start.is_some() || self.end.is_some() || self.funding_id.is_none()))
                || (self.source != X && (self.start.is_none() || self.end.is_none()))
                || (self.source == ADS && self.eu_political.is_none())
                || (self.source == META
                    && !matches!(
                        self.objective.as_deref(),
                        Some(
                            "OUTCOME_AWARENESS"
                                | "OUTCOME_TRAFFIC"
                                | "OUTCOME_ENGAGEMENT"
                                | "OUTCOME_LEADS"
                                | "OUTCOME_SALES"
                                | "OUTCOME_APP_PROMOTION"
                        )
                    ))
            {
                return Err(INVALID.into());
            }
        } else if self.name.is_some()
            || self.start.is_some()
            || self.end.is_some()
            || self.objective.is_some()
            || self.funding_id.is_some()
            || self.eu_political.is_some()
            || (self.campaign_id.is_none() && self.action != "inspect")
        {
            return Err(INVALID.into());
        }
        let amount = self.action == "budget" || (self.action == "create" && self.source != X);
        if amount != self.daily_budget.is_some()
            || amount != self.currency.is_some()
            || (self.action == "budget" && self.source == X && self.line_item_id.is_none())
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    fn range(&self, info: &Value) -> Result<(String, String), String> {
        let parse = |v: &Option<String>| {
            NaiveDate::parse_from_str(v.as_deref().ok_or(INVALID)?, "%Y-%m-%d").map_err(|_| INVALID)
        };
        let from = parse(&self.start)?;
        let to = parse(&self.end)?;
        let zone = string(&info["time_zone"])?
            .parse::<chrono_tz::Tz>()
            .map_err(|_| FAILED)?;
        if to < from || from < window(crate::time_util::now(), zone, "TODAY")?.0 {
            return Err(INVALID.into());
        }
        let times = |day: NaiveDate, t| -> Result<String, String> {
            let at = day
                .and_hms_opt(t, if t == 0 { 0 } else { 59 }, if t == 0 { 0 } else { 59 })
                .ok_or(INVALID)?;
            if self.source == ADS {
                return Ok(at.to_string());
            }
            Ok(zone
                .from_local_datetime(&at)
                .single()
                .ok_or(INVALID)?
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        };
        Ok((times(from, 0)?, times(to, 23)?))
    }

    fn summary(&self, mut info: Value) -> Result<Value, String> {
        let unit = currency(&info["currency"])?;
        let mut proposed = info["current_budget"].clone();
        if let Some(raw) = &self.daily_budget {
            let amount = micros(raw)?;
            let step = if self.source == META {
                meta_unit(unit)?
            } else {
                1
            };
            if self.currency.as_deref() != Some(unit)
                || amount == 0
                || amount > i64::MAX as u64
                || !amount.is_multiple_of(step)
            {
                return Err(INVALID.into());
            }
            proposed = display(amount).into();
        }
        let status = match self.action.as_str() {
            "enable" if matches!(info["status"].as_str(), Some("PAUSED" | "DRAFT")) => {
                match self.source.as_str() {
                    ADS => "ENABLED",
                    _ => "ACTIVE",
                }
            }
            "pause" if matches!(info["status"].as_str(), Some("ACTIVE" | "ENABLED")) => "PAUSED",
            "create" if self.source == X => "DRAFT",
            "create" => "PAUSED",
            "budget" if info["current_budget"].is_string() => string(&info["status"])?,
            "inspect" => info["status"].as_str().unwrap_or_default(),
            _ => return Err(INVALID.into()),
        }
        .to_owned();
        if self.action == "create" {
            info["name"] = json!(self.name);
            info["objective"] = if self.source == ADS {
                "SEARCH".into()
            } else {
                json!(self.objective)
            };
            info["eu_political"] = json!(self.eu_political);
            info["funding_id"] = json!(self.funding_id);
            if self.source != X {
                let (from, to) = self.range(&info)?;
                info["start"] = from.into();
                info["end"] = to.into();
            }
        }
        info["action"] = self.action.clone().into();
        info["proposed_status"] = status.into();
        info["proposed_budget"] = proposed;
        info["campaign_id"] = json!(self.campaign_id);
        info["line_item_id"] = json!(self.line_item_id);
        Ok(info)
    }
}

fn account(key: &str, row: &Value) -> Result<Value, String> {
    Ok(
        json!({"customer_id":key,"account":label(row,key),"currency":currency(field(row,&["currency","currencyCode"]))?,
        "time_zone":string(field(row,&["timeZone","timezone_name","timezone"]))?}),
    )
}

async fn google(
    a: &App,
    hub: &Hub,
    key: &str,
    manager: Option<&str>,
    change: &Change,
) -> Result<(Value, Option<Request>), String> {
    let query = if let Some(cid) = &change.campaign_id {
        format!("SELECT customer.id, customer.descriptive_name, customer.currency_code, customer.time_zone, customer.manager, campaign.id, campaign.name, campaign.status, campaign.start_date_time, campaign.end_date_time, campaign.campaign_budget, campaign_budget.amount_micros, campaign_budget.explicitly_shared, campaign_budget.reference_count FROM campaign WHERE campaign.id = {cid}")
    } else {
        "SELECT customer.id, customer.descriptive_name, customer.currency_code, customer.time_zone, customer.manager FROM customer".into()
    };
    let rows = google_ads::search(a, hub, key, manager, &query).await?;
    if rows.len() != 1
        || rows[0]["customer"]["id"] != key
        || rows[0]["customer"]["manager"] != false
    {
        return Err(FAILED.into());
    }
    let row = &rows[0];
    let mut info = account(key, &row["customer"])?;
    info["account"] = string(&row["customer"]["descriptiveName"])
        .unwrap_or(key)
        .into();
    let campaign = &row["campaign"];
    if let Some(cid) = &change.campaign_id {
        let budget = &row["campaignBudget"];
        let resource = string(&campaign["campaignBudget"])?;
        if campaign["id"] != *cid
            || campaign["resourceName"] != format!("customers/{key}/campaigns/{cid}")
            || resource
                .strip_prefix(&format!("customers/{key}/campaignBudgets/"))
                .is_none_or(|s| !account_id(META, s))
            || budget["resourceName"] != resource
            || budget["explicitlyShared"] != false
            || number(&budget["referenceCount"])? != 1
        {
            return Err("无法确认该活动使用独立预算。请到广告平台核对。".into());
        }
        info["name"] = string(&campaign["name"])?.into();
        info["status"] = string(&campaign["status"])?.into();
        info["budget_resource"] = resource.into();
        info["current_budget"] = display(number(&budget["amountMicros"])?).into();
        info["start"] = string(&campaign["startDateTime"])?.into();
        info["end"] = string(&campaign["endDateTime"])?.into();
    }
    let info = change.summary(info)?;
    let (resource, body) = match change.action.as_str() {
        "inspect" => return Ok((info, None)),
        "budget" => (
            "campaignBudgets",
            json!({"operations":[{"update":{"resourceName":campaign["campaignBudget"],"amountMicros":micros(string(&info["proposed_budget"])?)?.to_string()},"updateMask":"amountMicros"}]}),
        ),
        "create" => {
            let budget = format!("customers/{key}/campaignBudgets/-1");
            let flag = if change.eu_political.ok_or(INVALID)? {
                "CONTAINS_EU_POLITICAL_ADVERTISING"
            } else {
                "DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING"
            };
            (
                "googleAds",
                json!({"mutateOperations":[
                {"campaignBudgetOperation":{"create":{"resourceName":budget,"amountMicros":micros(string(&info["proposed_budget"])?)?.to_string(),"deliveryMethod":"STANDARD","explicitlyShared":false}}},
                {"campaignOperation":{"create":{"name":info["name"],"status":"PAUSED","campaignBudget":budget,"advertisingChannelType":"SEARCH","manualCpc":{},"containsEuPoliticalAdvertising":flag,"startDateTime":info["start"],"endDateTime":info["end"]}}}
            ],"partialFailure":false}),
            )
        }
        _ => (
            "campaigns",
            json!({"operations":[{"update":{"resourceName":campaign["resourceName"],"status":info["proposed_status"]},"updateMask":"status"}]}),
        ),
    };
    let mut request = Request {
        connector: ADS.into(),
        method: "POST".into(),
        path: format!("/customers/{key}/{resource}:mutate"),
        query: Default::default(),
        body: Some(body),
    };
    if let Some(manager) = manager {
        request
            .query
            .insert("login_customer_id".into(), manager.into());
    }
    Ok((info, Some(request)))
}

async fn meta(
    session: &Session<'_>,
    key: &str,
    row: &Value,
    change: &Change,
) -> Result<(Value, Option<Request>), String> {
    let mut row = row.clone();
    if field(&row, &["timezone", "timezone_name"]).is_null() {
        let rows=session.pages("ads_get_ad_entities",json!({"ad_account_id":key,"fields":["id","name","timezone_name"],"level":"account"}),&["data","entities","results"]).await?;
        if rows.len() != 1 || owner_id(META, &rows[0]["id"])? != key {
            return Err(FAILED.into());
        }
        row["timezone_name"] = rows[0]["timezone_name"].clone();
    }
    let mut info = account(key, &row)?;
    let scale = meta_unit(string(&info["currency"])?)?;
    if let Some(cid) = &change.campaign_id {
        let campaigns = session
            .pages(
                "ads_get_ad_entities",
                json!({"ad_account_id":key,"level":"campaign",
            "fields":["id","account_id","name","status","daily_budget","start_time","stop_time"],
            "filtering":[{"field":"campaign.id","operator":"IN","value":[cid]}]}),
                &["data", "entities", "results"],
            )
            .await?;
        if campaigns.len() != 1 || entity(META, &campaigns[0])? != *cid {
            return Err(FAILED.into());
        }
        let campaign = &campaigns[0];
        owns(META, key, campaign)?;
        info["name"] = string(&campaign["name"])?.into();
        info["status"] = string(&campaign["status"])?.into();
        let amount = number(&campaign["daily_budget"])?
            .checked_mul(scale)
            .filter(|n| *n > 0)
            .ok_or("该活动没有可核对的独立日预算。")?;
        info["current_budget"] = display(amount).into();
        info["start"] = string(&campaign["start_time"])?.into();
        info["end"] = campaign["stop_time"].clone();
    }
    let info = change.summary(info)?;
    let amount = || micros(string(&info["proposed_budget"])?).map(|n| n / scale);
    let (tool, args) = match change.action.as_str() {
        "inspect" => return Ok((info, None)),
        "create" => (
            "ads_create_campaign",
            json!({"ad_account_id":key,"campaign_name":info["name"],"buying_type":"AUCTION","objective":info["objective"],"campaign_daily_budget":amount()?,"campaign_start_time":info["start"],"campaign_stop_time":info["end"]}),
        ),
        "enable" => (
            "ads_activate_entity",
            json!({"ad_account_id":key,"entity_id":change.campaign_id,"entity_type":"campaign"}),
        ),
        _ => {
            let fields = if change.action == "pause" {
                json!({"status":"PAUSED"})
            } else {
                json!({"daily_budget":amount()?})
            };
            (
                "ads_update_entity",
                json!({"ad_account_id":key,"entity_id":change.campaign_id,"entity_type":"campaign","fields":fields}),
            )
        }
    };
    Ok((info, Some(session.request(tool, args, false)?)))
}

async fn x(
    session: &Session<'_>,
    key: &str,
    row: &Value,
    change: &Change,
) -> Result<(Value, Option<Request>), String> {
    let mut info = account(key, row)?;
    let mut args = json!({"account_id":key});
    if let Some(cid) = &change.campaign_id {
        let list = session
            .pages("list_campaigns", args.clone(), &["data", "campaigns"])
            .await?;
        let campaign = x_entity(&list, key, cid)?;
        info["name"] = string(&campaign["name"])?.into();
        info["status"] = string(&campaign["entity_status"])?.into();
        let items = session
            .pages("list_line_items", args.clone(), &["data", "line_items"])
            .await?;
        if let Some(item) = &change.line_item_id {
            let row = x_entity(&items, key, item)?;
            if row["campaign_id"] != *cid {
                return Err(FAILED.into());
            }
            args["line_item_id"] = item.clone().into();
            info["name"] = string(&row["name"])?.into();
            info["status"] = string(&row["entity_status"])?.into();
            info["current_budget"] =
                display(number(&row["daily_budget_amount_local_micro"])?).into();
            info["start"] = string(&row["start_time"])?.into();
            info["end"] = row["end_time"].clone();
        } else {
            args["campaign_id"] = cid.clone().into();
            let mut children = Vec::new();
            for row in items {
                owns(X, key, &row)?;
                if row["campaign_id"] != *cid {
                    continue;
                }
                let status = string(&row["entity_status"])?;
                if change.action == "enable" && !matches!(status, "DRAFT" | "PAUSED") {
                    return Err("请先核对并暂停活动中所有可花费的广告组，再单独申请启用。".into());
                }
                if change.action == "inspect" {
                    children.push(json!({"line_item_id":entity(X,&row)?,"status":status,"name":string(&row["name"])?}));
                }
            }
            info["line_items"] = children.into();
            info["budget_scope"] = "line_item".into();
        }
    } else {
        let funds = session
            .pages(
                "list_funding_instruments",
                args.clone(),
                &["data", "funding_instruments"],
            )
            .await?;
        let mut choices = Vec::new();
        for row in funds {
            owns(X, key, &row)?;
            if row["deleted"] == true || row["currency"] != info["currency"] {
                continue;
            }
            let id = entity(X, &row)?;
            if let Some(funding) = &change.funding_id {
                if funding == &id {
                    args["funding_instrument_id"] = id.into();
                }
            } else {
                choices.push(json!({"funding_id":id,"currency":info["currency"]}));
            }
        }
        if change.action == "inspect" {
            info["funding"] = choices.into();
        } else if args["funding_instrument_id"].is_null() {
            return Err(FAILED.into());
        }
        info["budget_scope"] = "line_item".into();
    }
    let info = change.summary(info)?;
    let line = change.line_item_id.is_some();
    let tool = match change.action.as_str() {
        "inspect" => return Ok((info, None)),
        "create" => {
            args["name"] = info["name"].clone();
            "create_campaign"
        }
        "enable" if line => "activate_line_item",
        "enable" => "activate_campaign",
        "budget" => {
            args["daily_budget_amount_local_micro"] =
                micros(string(&info["proposed_budget"])?)?.into();
            "update_line_item"
        }
        _ => {
            args["entity_status"] = "PAUSED".into();
            if line {
                "update_line_item"
            } else {
                "update_campaign"
            }
        }
    };
    Ok((info, Some(session.request(tool, args, false)?)))
}

fn x_entity<'a>(rows: &'a [Value], key: &str, id: &str) -> Result<&'a Value, String> {
    let mut found = None;
    for row in rows {
        owns(X, key, row)?;
        if row["id"] == id && (row["deleted"] == true || found.replace(row).is_some()) {
            return Err(FAILED.into());
        }
    }
    found.ok_or_else(|| FAILED.into())
}

enum Plan {
    Read(Value),
    Write(Request),
}

async fn plan(a: &App, hub: &Hub, targets: &[Target], args: Value) -> Result<Plan, String> {
    let change: Change = serde_json::from_value(args.clone()).map_err(|_| INVALID)?;
    change.validate()?;
    let source = change.source.as_str();
    let login_before = login(a, hub, source)?;
    let wanted = change.customer_id.as_deref();
    let mut matches = targets.iter().filter(
        |t| matches!(t,Target::Account{customer_id,..} if wanted.is_none_or(|id|id==customer_id)),
    );
    let Some(
        target @ Target::Account {
            customer_id: key,
            login_customer_id,
        },
    ) = matches.next()
    else {
        return Err(INVALID.into());
    };
    if matches.next().is_some() {
        if wanted.is_some() {
            return Err(INVALID.into());
        }
        let choices = report(a, hub, source, targets, json!({})).await?;
        if choices["choose_customer"].is_array() {
            return Ok(Plan::Read(choices));
        }
        return Err(INVALID.into());
    }
    let (summary, request) = if source == ADS {
        google(a, hub, key, login_customer_id.as_deref(), &change).await?
    } else {
        let session = Session::open(a, hub, source).await?;
        let rows = session.accounts().await?;
        let account = rows.get(key).ok_or(FAILED)?;
        if source == META {
            meta(&session, key, account, &change).await?
        } else {
            x(&session, key, account, &change).await?
        }
    };
    if login_before != login(a, hub, source)? {
        return Err(CHANGED.into());
    }
    let Some(request) = request else {
        return Ok(Plan::Read(summary));
    };
    Ok(Plan::Write(Request {
        connector: source.to_owned(),
        method: METHOD.into(),
        path: format!("/campaign/{}", change.action),
        query: Default::default(),
        body: Some(
            json!({"args":args,"target":target,"login":login_before,"preview":summary,"operation":request}),
        ),
    }))
}

pub(crate) fn authorize(c: &Connection, task: &str, request: &Request) -> Result<(), String> {
    let body = request.body.as_ref().ok_or(INVALID)?;
    if !crate::bot_resources::ads(&request.connector)
        || body["args"]["source"] != request.connector
        || !allowed(c, task, &request.connector)
            .map_err(|_| UNAVAILABLE)?
            .is_some_and(|targets| targets.iter().any(|t| json!(t) == body["target"]))
    {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

pub(crate) async fn submit(
    a: &App,
    bot: &str,
    task: &str,
    args: Value,
    targets: &[Target],
) -> Result<Value, String> {
    let proposal = plan(a, &a.connectors, targets, args.clone()).await?;
    reader(a, bot, task)?;
    let source = string(&args["source"])?;
    if allowed(&a.read_db(), task, source)
        .map_err(|_| UNAVAILABLE)?
        .as_deref()
        != Some(targets)
    {
        return Err(UNAVAILABLE.into());
    }
    match proposal {
        Plan::Read(reply) => Ok(reply),
        Plan::Write(request) => {
            crate::approvals::submit_prepared(a, bot, task, &request, || Ok(())).map_err(|e| e.1)
        }
    }
}

fn receipt(source: &str, preview: &Value, reply: Value) -> Result<Value, String> {
    let key = string(&preview["customer_id"])?;
    let create = preview["action"] == "create";
    let line = preview["line_item_id"].is_string();
    let mut campaign = preview["campaign_id"].clone();
    if source == ADS {
        if !reply["error"].is_null() || !reply["partialFailureError"].is_null() {
            return Err(FAILED.into());
        }
        let resource = if create {
            &reply["mutateOperationResponses"][1]["campaignResult"]["resourceName"]
        } else {
            &reply["results"][0]["resourceName"]
        };
        let kind = if preview["action"] == "budget" {
            "campaignBudgets"
        } else {
            "campaigns"
        };
        let suffix = string(resource)?
            .strip_prefix(&format!("customers/{key}/{kind}/"))
            .filter(|s| account_id(META, s))
            .ok_or(FAILED)?;
        if create {
            campaign = suffix.into();
        } else if kind == "campaigns" && campaign != suffix
            || kind == "campaignBudgets" && preview["budget_resource"] != *resource
        {
            return Err(FAILED.into());
        }
    } else {
        let data = payload(reply)?;
        let entity = if data["data"].is_object() {
            &data["data"]
        } else {
            &data
        };
        if entity.get("account_id").is_some() || entity.get("ad_account_id").is_some() {
            owns(source, key, entity)?;
        }
        let item = id(field(
            entity,
            if line {
                &["id", "line_item_id", "entity_id"]
            } else {
                &["id", "campaign_id", "entity_id"]
            },
        ))?;
        if !account_id(source, &item) {
            return Err(FAILED.into());
        }
        if create {
            campaign = item.into();
        } else if (if line {
            &preview["line_item_id"]
        } else {
            &campaign
        }) != &item
        {
            return Err(FAILED.into());
        }
        let status = field(entity, &["status", "entity_status"]);
        if !status.is_null() && *status != preview["proposed_status"] {
            return Err(FAILED.into());
        }
    }
    Ok(
        json!({"source":source,"customer_id":key,"campaign_id":campaign,"line_item_id":preview["line_item_id"],"action":"inspect"}),
    )
}

fn confirmed(preview: &Value, observed: &Value) -> bool {
    let time_matches = |key: &str| {
        if preview[key] == observed[key] {
            return true;
        }
        let parse = |value: &Value| {
            let raw = value[key].as_str()?;
            chrono::DateTime::parse_from_rfc3339(raw)
                .or_else(|_| chrono::DateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%z"))
                .ok()
        };
        parse(preview).is_some_and(|time| Some(time) == parse(observed))
    };
    [
        "customer_id",
        "line_item_id",
        "name",
        "currency",
        "time_zone",
    ]
    .iter()
    .all(|key| preview[*key] == observed[*key])
        && (preview["action"] == "create" || preview["campaign_id"] == observed["campaign_id"])
        && preview["proposed_status"] == observed["status"]
        && preview["proposed_budget"] == observed["current_budget"]
        && time_matches("start")
        && time_matches("end")
}

pub(crate) async fn run(
    a: &App,
    bot: &str,
    task: &str,
    request: &Request,
    check: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    let body = request.body.as_ref().ok_or(INVALID)?;
    let source = &request.connector;
    reader(a, bot, task)?;
    let targets = allowed(&a.read_db(), task, source)
        .map_err(|_| CHANGED)?
        .ok_or(CHANGED)?;
    let Plan::Write(current) = plan(a, &a.connectors, &targets, body["args"].clone()).await? else {
        return Err(CHANGED.into());
    };
    if json!(current) != json!(request) {
        return Err(CHANGED.into());
    }
    let operation: Request =
        serde_json::from_value(body["operation"].clone()).map_err(|_| INVALID)?;
    let hub = &a.connectors;
    let service = hub.connector(source).map_err(|_| CHANGED)?;
    // Take the credential once. A replacement login must never receive a pending write.
    let token = hub.token(a, service).await.map_err(|_| CHANGED)?;
    reader(a, bot, task)?;
    check()?;
    if json!(login(a, hub, source)?) != body["login"] {
        return Err(CHANGED.into());
    }
    let result = hub.send_campaign(a, service, &operation, &token).await;
    let unconfirmed = || json!({"status":202,"unconfirmed":true,"error":"平台未确认广告变更。请先核对活动现状，勿重复提交。"});
    let current = || {
        check().is_ok()
            && reader(a, bot, task).is_ok()
            && login(a, hub, source).map(|v| json!(v)).ok().as_ref() == Some(&body["login"])
    };
    if !current() {
        return Ok(unconfirmed());
    }
    let Ok(reply) = result else {
        return Ok(unconfirmed());
    };
    if reply["isError"] == true || reply["rejected"] == true {
        return Err("平台拒绝了这项变更，请核对账户权限和活动设置。".into());
    }
    let preview = &body["preview"];
    let Ok(inspect) = receipt(source, preview, reply) else {
        return Ok(unconfirmed());
    };
    // A provider receipt alone does not prove a spend or status change. Re-read the
    // scoped object once. Never issue a second write on a timeout or stale response.
    let Ok(Plan::Read(mut observed)) = plan(a, hub, &targets, inspect).await else {
        return Ok(unconfirmed());
    };
    if !current() || !confirmed(preview, &observed) {
        return Ok(unconfirmed());
    }
    observed["source"] = json!(source);
    observed["action"] = preview["action"].clone();
    Ok(json!({"status":200,"data":observed,"verified":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::tests::{ad_hub, ad_response, ad_tool, listing, mock};

    fn target(id: &str) -> [Target; 1] {
        [Target::Account {
            customer_id: id.into(),
            login_customer_id: None,
        }]
    }

    #[tokio::test]
    async fn meta_creates_only_paused_with_exact_account_currency_and_no_activation() {
        let a = crate::solo_app();
        let hub = ad_hub(META);
        let mut replies = listing(json!([
            ad_tool("ads_get_ad_accounts", &[]),
            ad_tool(
                "ads_create_campaign",
                &[
                    ("ad_account_id", "string"),
                    ("campaign_name", "string"),
                    ("buying_type", "string"),
                    ("objective", "string"),
                    ("campaign_daily_budget", "integer"),
                    ("campaign_start_time", "string"),
                    ("campaign_stop_time", "string")
                ]
            )
        ]));
        let account = json!({"accounts":[{"id":"act_55","name":"Test","currency":"USD","timezone_name":"America/New_York"}]});
        for _ in 0..3 {
            replies.extend(ad_response(account.clone()))
        }
        let mut calls = mock(&hub, replies).await;
        let mut args = json!({"action":"create","name":"Launch","source":META,"currency":"USD","daily_budget":"12.34",
            "objective":"OUTCOME_TRAFFIC","start":"2098-01-20","end":"2098-07-05"});
        let Plan::Write(request) = plan(&a, &hub, &target("55"), args.clone()).await.unwrap()
        else {
            panic!()
        };
        let body = request.body.unwrap();
        let p = &body["preview"];
        assert_eq!(p["proposed_status"], "PAUSED");
        assert_eq!(p["proposed_budget"], "12.34");
        assert_eq!(p["start"], "2098-01-20T00:00:00-05:00");
        assert_eq!(p["end"], "2098-07-05T23:59:59-04:00");
        assert_eq!(body["operation"]["path"], "/ads_create_campaign");
        assert_eq!(body["operation"]["body"]["campaign_daily_budget"], 1234);
        let good =
            json!({"structuredContent":{"account_id":"55","campaign_id":"322","status":"PAUSED"}});
        let get = receipt(META, p, good.clone()).unwrap();
        assert_eq!(get["campaign_id"], "322");
        assert_eq!(get["action"], "inspect");
        for (key, value) in [("account_id", "56"), ("status", "ACTIVE")] {
            let mut bad = good.clone();
            bad["structuredContent"][key] = value.into();
            assert!(receipt(META, p, bad).is_err());
        }
        args["currency"] = "JPY".into();
        assert!(plan(&a, &hub, &target("55"), args.clone()).await.is_err());
        args["currency"] = "USD".into();
        args["daily_budget"] = "12.345".into();
        assert!(plan(&a, &hub, &target("55"), args).await.is_err());
        while let Ok(call) = calls.try_recv() {
            assert!(!call.contains("ads_create_campaign"))
        }
    }

    #[tokio::test]
    async fn x_budgets_require_a_line_of_this_campaign_and_creations_are_drafts() {
        let a = crate::solo_app();
        let hub = ad_hub(X);
        let mut replies = listing(json!([
            ad_tool("list_ads_accounts", &[]),
            ad_tool("list_campaigns", &[("account_id", "string")]),
            ad_tool("list_line_items", &[("account_id", "string")]),
            ad_tool("list_funding_instruments", &[("account_id", "string")]),
            ad_tool(
                "create_campaign",
                &[
                    ("account_id", "string"),
                    ("name", "string"),
                    ("funding_instrument_id", "string")
                ]
            ),
            ad_tool(
                "activate_campaign",
                &[("account_id", "string"), ("campaign_id", "string")]
            ),
            ad_tool(
                "update_line_item",
                &[
                    ("account_id", "string"),
                    ("line_item_id", "string"),
                    ("daily_budget_amount_local_micro", "integer")
                ]
            )
        ]));
        let accounts =
            json!({"data":[{"id":"acc","name":"Test","currency":"JPY","timezone":"Asia/Tokyo"}]});
        replies.extend(ad_response(accounts.clone()));
        replies.extend(ad_response(
            json!({"data":[{"id":"fd","account_id":"acc","currency":"JPY"}]}),
        ));
        for parent in ["cc", "other", "cc"] {
            replies.extend(ad_response(accounts.clone()));
            replies.extend(ad_response(json!({"data":[{"id":"cc","account_id":"acc","name":"Launch","entity_status":"PAUSED"}]})));
            replies.extend(ad_response(json!({"data":[{"id":"line","account_id":"acc","campaign_id":parent,"name":"East",
                "entity_status":"ACTIVE","daily_budget_amount_local_micro":"500000000","start_time":"2026-12-20T00:00:00Z"}]})));
        }
        let _calls = mock(&hub, replies).await;
        let create = json!({"source":X,"action":"create","name":"Campaign","funding_id":"fd"});
        let Plan::Write(draft) = plan(&a, &hub, &target("acc"), create).await.unwrap() else {
            panic!()
        };
        let draft = draft.body.unwrap();
        assert_eq!(draft["preview"]["proposed_status"], "DRAFT");
        assert_eq!(draft["operation"]["body"]["funding_instrument_id"], "fd");
        let edit = json!({"source":X,"action":"budget","campaign_id":"cc","line_item_id":"line","daily_budget":"780","currency":"JPY"});
        let Plan::Write(change) = plan(&a, &hub, &target("acc"), edit.clone()).await.unwrap()
        else {
            panic!()
        };
        let data = change.body.unwrap();
        let p = &data["preview"];
        assert_eq!(p["current_budget"], "500");
        assert_eq!(data["operation"]["path"], "/update_line_item");
        assert_eq!(
            data["operation"]["body"]["daily_budget_amount_local_micro"],
            780_000_000
        );
        let mut observed = p.clone();
        assert!(!confirmed(p, &observed));
        observed["current_budget"] = "780".into();
        assert!(confirmed(p, &observed));
        assert!(plan(&a, &hub, &target("acc"), edit).await.is_err());
        assert!(plan(
            &a,
            &hub,
            &target("acc"),
            json!({"source":X,"action":"enable","campaign_id":"cc"})
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn google_search_creation_binds_the_declaration_and_the_two_operations() {
        let a = crate::solo_app();
        let hub = ad_hub(ADS);
        let _reads=mock(&hub,vec![("200 OK",json!({"results":[{"customer":{
            "id":"1000000001","descriptiveName":"Customer","manager":false,"currencyCode":"USD","timeZone":"Asia/Tokyo"}}]}).to_string())]).await;
        let targets = target("1000000001");
        let mut args = json!({"source":ADS,"action":"create","name":"Search","currency":"USD","daily_budget":"50","start":"2098-02-15","end":"2098-02-21"});
        assert!(plan(&a, &hub, &targets, args.clone()).await.is_err());
        args["eu_political"] = false.into();
        let Plan::Write(request) = plan(&a, &hub, &targets, args).await.unwrap() else {
            panic!()
        };
        let body = request.body.unwrap();
        let operation = &body["operation"]["body"];
        let ops = &operation["mutateOperations"];
        assert_eq!(operation["partialFailure"], false);
        assert_eq!(
            ops[0]["campaignBudgetOperation"]["create"]["explicitlyShared"],
            false
        );
        let campaign = &ops[1]["campaignOperation"]["create"];
        assert_eq!(campaign["status"], "PAUSED");
        assert_eq!(
            campaign["containsEuPoliticalAdvertising"],
            "DOES_NOT_CONTAIN_EU_POLITICAL_ADVERTISING"
        );
        assert_eq!(
            campaign["campaignBudget"],
            ops[0]["campaignBudgetOperation"]["create"]["resourceName"]
        );
        let partial = json!({"partialFailureError":{"code":1},"mutateOperationResponses":[{},{"campaignResult":{"resourceName":"customers/1000000001/campaigns/8"}}]});
        assert!(receipt(ADS, &body["preview"], partial).is_err());
    }
}
