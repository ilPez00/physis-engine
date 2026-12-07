//! The GLEIF adapter (`api.gleif.org/api/v1`, no auth) — legal identity for
//! a company: the LEI, the legal name, the jurisdiction it is registered in,
//! the registration status, and where it is registered.
//!
//! This is the piece a market screen cannot supply. A country total says
//! where demand is; it says nothing about *which legal person* buys. GLEIF is
//! the public registry of Legal Entity Identifiers, so it answers "does this
//! company exist as a registered entity, in which jurisdiction, and is that
//! registration still valid" without guessing from a website.
//!
//! What it does **not** answer, and this adapter does not pretend to: whether
//! a company distributes a given product, how large it is, or whether it would
//! buy anything. An LEI is identity, not intent, and not a revenue figure.
//!
//! Identity: `ext:gleif:entities:{lei}`. The LEI is the company's own
//! identifier, so two spellings of a name collapse onto one subject and a
//! renamed entity appends a row rather than forking a second one.
//!
//! Verified live 2026-11-18: a search for `Nuva` returns 14 records, none of
//! them Italian (`--jurisdiction IT` returns zero). That is the honest answer
//! for an Italian SME without an LEI, and it is why the layer reports a count
//! of matches rather than "found the company".

use chrono::{DateTime, Utc};
use physis_kernel::Observation;
use serde_json::Value;
use std::collections::BTreeMap;

pub const PROVIDER: &str = "gleif";
pub const LAYER: &str = "entities";

/// Legal-name search, optionally restricted to a jurisdiction (ISO 3166-1
/// alpha-2). Brackets are pre-encoded: they are part of GLEIF's filter
/// syntax, not of the value.
pub const DEFAULT_URL: &str = "https://api.gleif.org/api/v1/lei-records?filter%5Bentity.legalName%5D={name}&page%5Bsize%5D={limit}{jurisdiction}";

/// One legal entity as GLEIF records it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub lei: String,
    pub name: String,
    pub jurisdiction: String,
    pub legal_form: String,
    pub category: String,
    /// `ACTIVE` / `INACTIVE` — the entity's own status.
    pub entity_status: String,
    /// `ISSUED` / `LAPSED` / `RETIRED` / ... — the LEI's registration status.
    pub registration_status: String,
    pub country: String,
    pub city: String,
    pub region: String,
    pub postal_code: String,
    pub address: String,
    pub registered_as: String,
    pub registered_at: String,
    pub initial_registration: String,
    pub last_update: String,
    pub conformity: String,
}

impl Entity {
    pub fn subject(&self) -> String {
        format!("ext:{PROVIDER}:{LAYER}:{}", self.lei)
    }

    fn content_key(&self) -> String {
        // Identity plus the fields a registry can change under the same LEI.
        // A rename or a move appends; an identical re-fetch does not.
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.subject(),
            self.name,
            self.entity_status,
            self.registration_status,
            self.city,
            self.address
        )
    }

    fn props(&self) -> BTreeMap<String, String> {
        let mut props = BTreeMap::new();
        let fields = [
            ("name", &self.name),
            ("jurisdiction", &self.jurisdiction),
            ("legal_form", &self.legal_form),
            ("category", &self.category),
            ("entity_status", &self.entity_status),
            ("registration_status", &self.registration_status),
            ("country", &self.country),
            ("city", &self.city),
            ("region", &self.region),
            ("postal_code", &self.postal_code),
            ("address", &self.address),
            ("registered_as", &self.registered_as),
            ("registered_at", &self.registered_at),
            ("initial_registration", &self.initial_registration),
            ("last_update", &self.last_update),
            ("conformity", &self.conformity),
        ];
        for (k, v) in fields {
            if !v.is_empty() {
                props.insert(k.to_string(), v.clone());
            }
        }
        props
    }
}

fn text(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_string()
}

fn pointer_str(a: &Value, path: &str) -> String {
    text(a.pointer(path))
}

fn address_of(addr: &Value) -> (String, String) {
    let lines = addr
        .get("addressLines")
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    (lines, text(addr.get("postalCode")))
}

/// Parse a GLEIF `lei-records` search response.
///
/// Refusals: `no-lei` (a record without its own identifier) and `no-name`.
/// A search that matches nothing is not a refusal — it is an empty result,
/// and the receipt says `parsed 0`.
pub fn parse_entities(json: &str) -> Result<(Vec<Entity>, BTreeMap<String, usize>), String> {
    let root: Value = serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    if let Some(errors) = root.get("errors") {
        return Err(format!(
            "GLEIF refused the request: {}",
            serde_json::to_string(errors).unwrap_or_else(|_| "unprintable error".into())
        ));
    }
    let rows = root
        .get("data")
        .and_then(Value::as_array)
        .ok_or("not a GLEIF lei-records response: no `data` array")?;
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    let mut bump = |reason: &str| *refused.entry(reason.to_string()).or_insert(0) += 1;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let lei = row
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                row.pointer("/attributes/lei")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        let Some(lei) = lei else {
            bump("no-lei");
            continue;
        };
        let a = row.get("attributes").cloned().unwrap_or(Value::Null);
        let name = pointer_str(&a, "/entity/legalName/name");
        if name.is_empty() {
            bump("no-name");
            continue;
        }
        let addr = a
            .pointer("/entity/legalAddress")
            .cloned()
            .unwrap_or(Value::Null);
        let (address, postal_code) = address_of(&addr);
        out.push(Entity {
            lei,
            name,
            jurisdiction: pointer_str(&a, "/entity/jurisdiction"),
            legal_form: pointer_str(&a, "/entity/legalForm/id"),
            category: pointer_str(&a, "/entity/category"),
            entity_status: pointer_str(&a, "/entity/status"),
            registration_status: pointer_str(&a, "/registration/status"),
            country: text(addr.get("country")),
            city: text(addr.get("city")),
            region: text(addr.get("region")),
            postal_code,
            address,
            registered_as: pointer_str(&a, "/entity/registeredAs"),
            registered_at: pointer_str(&a, "/entity/registeredAt/id"),
            initial_registration: pointer_str(&a, "/registration/initialRegistrationDate"),
            last_update: pointer_str(&a, "/registration/lastUpdateDate"),
            conformity: pointer_str(&a, "/conformityFlag"),
        });
    }
    Ok((out, refused))
}

/// Build rows for entities the log does not already hold.
pub fn to_rows(
    entities: &[Entity],
    existing: &[Observation],
    at: DateTime<Utc>,
    produced_by: &str,
) -> (Vec<Observation>, usize) {
    let prefix = format!("ext:{PROVIDER}:{LAYER}:");
    let mut held: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for o in existing.iter().filter(|o| o.subject.starts_with(&prefix)) {
        held.insert(format!(
            "{}|{}|{}|{}|{}|{}",
            o.subject,
            o.props.get("name").cloned().unwrap_or_default(),
            o.props.get("entity_status").cloned().unwrap_or_default(),
            o.props
                .get("registration_status")
                .cloned()
                .unwrap_or_default(),
            o.props.get("city").cloned().unwrap_or_default(),
            o.props.get("address").cloned().unwrap_or_default()
        ));
    }
    let mut next = existing.iter().map(|o| o.seq).max().map_or(0, |s| s + 1);
    let mut rows = Vec::new();
    let mut already = 0usize;
    for e in entities {
        if !held.insert(e.content_key()) {
            already += 1;
            continue;
        }
        let mut obs = Observation::new(format!("connector:{PROVIDER}"), e.subject());
        obs.at = at;
        obs.seq = next;
        next += 1;
        obs.produced_by = Some(produced_by.to_string());
        obs.props = e.props();
        rows.push(obs);
    }
    (rows, already)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// A real record (NUVA TETUAN, S.L., ES) trimmed to the fields the
    /// adapter reads, plus one record with no identity.
    const FIXTURE: &str = r#"{
      "meta":{"pagination":{"total":14}},
      "data":[
        {"type":"lei-records","id":"9598005TY4HK9DVKGF20","attributes":{
          "lei":"9598005TY4HK9DVKGF20",
          "entity":{
            "legalName":{"name":"NUVA TETUAN, S.L.","language":"es"},
            "legalAddress":{"addressLines":["C/ VELAZQUEZ 100 2 IZQUIERDA"],
              "city":"Madrid","region":"ES-M","country":"ES","postalCode":"28006"},
            "jurisdiction":"ES","category":"GENERAL",
            "legalForm":{"id":"DP3Q"},
            "registeredAt":{"id":"RA000533"},
            "registeredAs":"1000310137648",
            "status":"ACTIVE"},
          "registration":{"initialRegistrationDate":"2025-03-19T08:04:32Z",
            "lastUpdateDate":"2026-10-12T11:46:22Z","status":"ISSUED"},
          "conformityFlag":"CONFORMING"}},
        {"type":"lei-records","id":"","attributes":{"entity":{"legalName":{"name":"X"}}}}
      ]
    }"#;

    fn clock() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 18, 12, 0, 0).unwrap()
    }

    #[test]
    fn parses_identity_address_and_both_statuses() {
        let (entities, refused) = parse_entities(FIXTURE).unwrap();
        assert_eq!(entities.len(), 1);
        assert_eq!(refused["no-lei"], 1);
        let e = &entities[0];
        assert_eq!(e.lei, "9598005TY4HK9DVKGF20");
        assert_eq!(e.name, "NUVA TETUAN, S.L.");
        assert_eq!(e.jurisdiction, "ES");
        assert_eq!(e.entity_status, "ACTIVE");
        assert_eq!(e.registration_status, "ISSUED");
        assert_eq!(e.country, "ES");
        assert_eq!(e.city, "Madrid");
        assert_eq!(e.address, "C/ VELAZQUEZ 100 2 IZQUIERDA");
        assert_eq!(e.postal_code, "28006");
    }

    #[test]
    fn identity_is_the_lei_not_the_name() {
        let (entities, _) = parse_entities(FIXTURE).unwrap();
        let (rows, _) = to_rows(&entities, &[], clock(), "test");
        assert_eq!(rows[0].subject, "ext:gleif:entities:9598005TY4HK9DVKGF20");
        assert_eq!(rows[0].props["name"], "NUVA TETUAN, S.L.");
        assert_eq!(rows[0].props["entity_status"], "ACTIVE");
        assert_eq!(rows[0].props["registered_as"], "1000310137648");
    }

    #[test]
    fn a_rename_appends_and_an_unchanged_refetch_does_not() {
        let (entities, _) = parse_entities(FIXTURE).unwrap();
        let (first, _) = to_rows(&entities, &[], clock(), "test");
        let (again, already) = to_rows(&entities, &first, clock(), "test");
        assert!(again.is_empty());
        assert_eq!(already, 1);

        let mut renamed = entities.clone();
        renamed[0].name = "NUVA TETUAN SOCIEDAD LIMITADA".into();
        let (rows, _) = to_rows(&renamed, &first, clock(), "test");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].subject, "ext:gleif:entities:9598005TY4HK9DVKGF20",
            "the LEI is the identity across a rename"
        );
        assert_eq!(rows[0].props["name"], "NUVA TETUAN SOCIEDAD LIMITADA");
    }

    #[test]
    fn an_empty_search_is_an_empty_result_not_a_refusal() {
        let (entities, refused) = parse_entities(r#"{"data":[],"meta":{}}"#).unwrap();
        assert!(entities.is_empty());
        assert!(refused.is_empty());
    }

    #[test]
    fn an_api_error_is_surfaced_rather_than_read_as_no_results() {
        let err =
            parse_entities(r#"{"errors":[{"status":"400","title":"bad filter"}]}"#).unwrap_err();
        assert!(err.contains("refused the request"), "{err}");
        assert!(err.contains("bad filter"), "{err}");
    }
}
