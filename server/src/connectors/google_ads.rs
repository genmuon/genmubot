//! Fixed reporting queries for a restricted Google Ads connection. Never accept GAQL, headers,
//! arbitrary resource names, a raw response or a write from the reporting tool.
use super::{Hub, Request};
use crate::bot_resources::{customer, Choice, Target, ADS};
use serde::Deserialize;
use serde_json::{json, Value};

const FAILED: &str = "Google Ads 未能返回完整报表，请检查连接和账户权限。";
const ACCOUNT: &str =
    "SELECT customer.id, customer.descriptive_name, customer.manager FROM customer";
const CLIENTS: &str = "SELECT customer_client.id, customer_client.descriptive_name, customer_client.manager FROM customer_client WHERE customer_client.manager = FALSE";

// Re-authentication while traversing the hierarchy or reading a report invalidates the result.
// No access token or other credential is retained.
fn verified(a: &crate::App, hub: &Hub) -> Result<(Option<String>, String), String> {
    super::ads::login(a, hub, ADS).map_err(|_| FAILED.to_owned())
}

async fn read(a: &crate::App, hub: &Hub, request: &Request) -> Result<Value, String> {
    let login = verified(a, hub)?;
    let result = hub.request_whole(a, request).await.map_err(|_| FAILED)?;
    if verified(a, hub)? != login
        || result["status"] != 200
        || result["truncated"] == true
        || !result["data"].is_object()
        || !result["data"]["error"].is_null()
    {
        return Err(FAILED.into());
    }
    Ok(result["data"].clone())
}

pub(super) async fn search(
    a: &crate::App,
    hub: &Hub,
    id: &str,
    manager: Option<&str>,
    query: &str,
) -> Result<Vec<Value>, String> {
    if !customer(id) || manager.is_some_and(|m| !customer(m)) {
        return Err(FAILED.into());
    }
    let mut request = Request {
        connector: ADS.into(),
        method: "POST".into(),
        path: format!("/customers/{id}/googleAds:search"),
        query: Default::default(),
        body: None,
    };
    if let Some(manager) = manager {
        request
            .query
            .insert("login_customer_id".into(), manager.into());
    }
    let mut body = json!({"query":query});
    let mut rows = Vec::new();
    // Never advertise a partial directory or total. Bound even empty pages.
    for _ in 0..10 {
        request.body = Some(body.clone());
        let mut data = read(a, hub, &request).await?;
        if let Some(page) = data.get_mut("results") {
            rows.append(page.as_array_mut().ok_or(FAILED)?);
        } else if data.get("fieldMask").is_none() {
            return Err(FAILED.into());
        }
        if rows.len() > 10_000 {
            return Err(FAILED.into());
        }
        match data.get("nextPageToken") {
            None => return Ok(rows),
            Some(token) if token.as_str() == Some("") => return Ok(rows),
            Some(token) if token.is_string() => body["pageToken"] = token.clone(),
            _ => return Err(FAILED.into()),
        }
    }
    Err(FAILED.into())
}

fn account(row: &Value, login: Option<&str>) -> Result<Choice, String> {
    let id = row["id"].as_str().filter(|id| customer(id)).ok_or(FAILED)?;
    if row["manager"] != false || login == Some(id) {
        return Err(FAILED.into());
    }
    Ok(Choice {
        target: Target::Account {
            customer_id: id.into(),
            login_customer_id: login.map(str::to_owned),
        },
        name: row["descriptiveName"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    })
}

/// listAccessibleCustomers returns direct logins. For a manager use its transitive client
/// directory and bind the login to each non-manager customer.
pub(crate) async fn accounts(a: &crate::App, hub: &Hub) -> Result<Vec<Choice>, String> {
    let login = verified(a, hub)?;
    let data = read(
        a,
        hub,
        &Request {
            connector: ADS.into(),
            method: "GET".into(),
            path: "/customers:listAccessibleCustomers".into(),
            query: Default::default(),
            body: None,
        },
    )
    .await?;
    let names = data["resourceNames"].as_array().ok_or(FAILED)?;
    let mut options = Vec::new();
    for name in names {
        let id = name
            .as_str()
            .and_then(|s| s.strip_prefix("customers/"))
            .filter(|s| customer(s))
            .ok_or(FAILED)?;
        let rows = search(a, hub, id, None, ACCOUNT).await?;
        if rows.len() != 1 || rows[0]["customer"]["id"] != id {
            return Err(FAILED.into());
        }
        let row = &rows[0]["customer"];
        if row["manager"] == true {
            for client in search(a, hub, id, Some(id), CLIENTS).await? {
                options.push(account(&client["customerClient"], Some(id))?);
            }
        } else {
            options.push(account(row, None)?);
        }
    }
    if verified(a, hub)? != login {
        return Err(FAILED.into());
    }
    Ok(options)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    customer_id: Option<String>,
    period: Option<String>,
    campaigns: Option<bool>,
}

/// Return only fields of the requested customer. Keep money in integer micros, including large
/// amounts. Empty or unavailable periods are never synthesized as zero.
pub(crate) async fn report(
    a: &crate::App,
    hub: &Hub,
    targets: &[Target],
    args: Value,
) -> Result<Value, String> {
    let args: Report = serde_json::from_value(args).map_err(|_| FAILED)?;
    let period = args.period.as_deref().unwrap_or("YESTERDAY");
    if !matches!(
        period,
        "TODAY" | "YESTERDAY" | "LAST_7_DAYS" | "LAST_30_DAYS" | "THIS_MONTH" | "LAST_MONTH"
    ) {
        return Err(FAILED.into());
    }
    let mut ids = std::collections::BTreeMap::new();
    for target in targets {
        let Target::Account {
            customer_id,
            login_customer_id,
        } = target
        else {
            return Err(FAILED.into());
        };
        if ids
            .insert(customer_id.as_str(), login_customer_id.as_deref())
            .is_some()
        {
            return Err(FAILED.into());
        }
    }
    let login = verified(a, hub)?;
    let id = match args.customer_id.as_deref() {
        Some(id) => id,
        None if ids.len() == 1 => ids.keys().next().unwrap(),
        None if ids.len() > 1 => {
            // Resolve only selected customers. A revoked account must not be offered from a
            // stale label or from the unrestricted manager directory.
            let mut choices = Vec::new();
            for (id, manager) in &ids {
                let Ok(rows) = search(a, hub, id, *manager, ACCOUNT).await else {
                    continue;
                };
                if rows.len() == 1
                    && rows[0]["customer"]["id"] == *id
                    && rows[0]["customer"]["manager"] == false
                {
                    choices.push(json!({"customer_id":id, "name":rows[0]["customer"]["descriptiveName"].as_str().unwrap_or_default()}));
                }
            }
            if choices.is_empty() || verified(a, hub)? != login {
                return Err(FAILED.into());
            }
            return Ok(json!({"choose_customer":choices,"incomplete":choices.len()!=ids.len()}));
        }
        None => return Err(FAILED.into()),
    };
    let manager = *ids.get(id).ok_or(FAILED)?;
    let campaigns = args.campaigns.unwrap_or(false);
    let (extra, from) = if campaigns {
        (", campaign.id, campaign.name", "campaign")
    } else {
        ("", "customer")
    };
    let query=format!("SELECT customer.id, customer.descriptive_name, customer.currency_code, customer.time_zone, segments.date, metrics.cost_micros, metrics.clicks, metrics.impressions{extra} FROM {from} WHERE segments.date DURING {period} ORDER BY segments.date DESC");
    let requested_at = crate::time_util::now();
    let rows = search(a, hub, id, manager, &query).await?;
    if verified(a, hub)? != login {
        return Err(FAILED.into());
    }
    let retrieved_at = crate::time_util::now();
    let mut seen = std::collections::HashSet::new();
    let mut days = std::collections::HashSet::new();
    let range = rows
        .first()
        .map(|first| -> Result<_, String> {
            let zone = first["customer"]["timeZone"]
                .as_str()
                .ok_or(FAILED)?
                .parse()
                .map_err(|_| FAILED)?;
            let range = super::ads::window(requested_at, zone, period)?;
            // A request that straddles midnight has no single safe relative period.
            if range != super::ads::window(retrieved_at, zone, period)? {
                return Err(FAILED.into());
            }
            Ok(range.0..range.1)
        })
        .transpose()?;
    let mut result = Vec::new();
    let mut info = None;
    for row in rows {
        let c = &row["customer"];
        let date = row["segments"]["date"].as_str().ok_or(FAILED)?;
        if c["id"] != id
            || c.get("resourceName")
                .is_some_and(|v| v != &format!("customers/{id}"))
            || !c["currencyCode"]
                .as_str()
                .is_some_and(|s| s.len() == 3 && s.bytes().all(|v| v.is_ascii_uppercase()))
        {
            return Err(FAILED.into());
        }
        let details = json!({"id":id,"name":c["descriptiveName"],"currency":c["currencyCode"],"time_zone":c["timeZone"]});
        if info.get_or_insert_with(|| details.clone()) != &details {
            return Err(FAILED.into());
        }
        let actual = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| FAILED)?;
        if range.as_ref().is_none_or(|dates| !dates.contains(&actual)) {
            return Err(FAILED.into());
        }
        days.insert(actual);
        let metrics = &row["metrics"];
        let count = |k: &str| {
            metrics[k]
                .as_str()
                .and_then(|v| v.parse::<u64>().ok())
                .or_else(|| metrics[k].as_u64())
                .ok_or(FAILED)
        };
        let mut item = json!({"date":row["segments"]["date"],"cost_micros":count("costMicros")?,
            "clicks":count("clicks")?,"impressions":count("impressions")?});
        if campaigns {
            let campaign = &row["campaign"];
            let key = campaign["id"].as_str().ok_or(FAILED)?;
            if key.parse::<u64>().is_err()
                || campaign["resourceName"] != format!("customers/{id}/campaigns/{key}")
            {
                return Err(FAILED.into());
            }
            item["campaign_id"] = key.into();
            item["campaign_name"] = campaign["name"].clone();
        }
        if !seen.insert((
            date.to_owned(),
            item["campaign_id"].as_str().map(str::to_owned),
        )) {
            return Err(FAILED.into());
        }
        result.push(item);
    }
    let incomplete =
        range.is_none_or(|dates| (dates.end - dates.start).num_days() as usize != days.len());
    Ok(
        json!({"source":"Google Ads","customer_id":id,"account":info,"period":period,"rows":result,
        "retrieved_at":retrieved_at, "incomplete":incomplete}),
    )
}
