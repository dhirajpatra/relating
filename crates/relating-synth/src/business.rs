//! NorthWind PLUS living-business template: a seeded, deterministic business
//! simulation covering six concurrent processes:
//!
//! 1. Customers place orders (`Customer -PLACED-> CustomerOrder -CONTAINS-> Product`).
//! 2. Inventory is monitored and purchase orders are raised (`InventoryLevel -TRACKS-> Product`, `PurchaseOrder -ORDERS-> Product`).
//! 3. Purchase orders pass multi-level approval (`Approval -REVIEWS-> PurchaseOrder`).
//! 4. Suppliers answer requests for quotation (`PurchaseOrder -RFQ_SENT-> Supplier -QUOTED-> Quotation -FOR_PRODUCT-> Product`, winner via `BASED_ON`).
//! 5. Deliveries arrive and restock inventory (`Delivery -FULFILLS-> PurchaseOrder`, `-RESTOCKS-> Product`).
//! 6. Orders are fulfilled and shipped with tracking (`CustomerOrder -FULFILLED_BY-> Shipment`).
//!
//! Every node carries a stable `uid` and `_synthetic: true`, so template
//! output materializes, migrates, and verifies exactly like profiled
//! fixtures. Simulation days are batch steps, not wall-clock time: wire the
//! output to connector polling plus delta sync for a continuously running
//! business. Labels and relationship types match
//! `tests/fixtures/northwind-plus-ontology.json` exactly.

use crate::error::SynthError;
use crate::generate::{SynthDataset, SynthNode, SynthRel, SynthStats};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const TEMPLATE_NORTHWIND_PLUS: &str = "northwind-plus";

fn default_days() -> u32 {
    30
}
fn default_customers() -> usize {
    20
}
fn default_products() -> usize {
    15
}
fn default_suppliers() -> usize {
    5
}
fn default_orders_per_day() -> usize {
    3
}
fn default_max_nodes() -> usize {
    50_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusinessConfig {
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_days")]
    pub days: u32,
    #[serde(default = "default_customers")]
    pub customers: usize,
    #[serde(default = "default_products")]
    pub products: usize,
    #[serde(default = "default_suppliers")]
    pub suppliers: usize,
    #[serde(default = "default_orders_per_day")]
    pub orders_per_day: usize,
    #[serde(default = "default_max_nodes")]
    pub max_nodes: usize,
}

impl Default for BusinessConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            days: default_days(),
            customers: default_customers(),
            products: default_products(),
            suppliers: default_suppliers(),
            orders_per_day: default_orders_per_day(),
            max_nodes: default_max_nodes(),
        }
    }
}

impl BusinessConfig {
    pub fn validate(&self) -> Result<(), SynthError> {
        if !(1..=365).contains(&self.days) {
            return Err(SynthError::Invalid(
                "business.days must be between 1 and 365".to_string(),
            ));
        }
        if !(1..=1000).contains(&self.customers) {
            return Err(SynthError::Invalid(
                "business.customers must be between 1 and 1000".to_string(),
            ));
        }
        if !(1..=500).contains(&self.products) {
            return Err(SynthError::Invalid(
                "business.products must be between 1 and 500".to_string(),
            ));
        }
        if !(1..=100).contains(&self.suppliers) {
            return Err(SynthError::Invalid(
                "business.suppliers must be between 1 and 100".to_string(),
            ));
        }
        if self.orders_per_day > 100 {
            return Err(SynthError::Invalid(
                "business.orders_per_day must be at most 100".to_string(),
            ));
        }
        if self.max_nodes == 0 {
            return Err(SynthError::Invalid(
                "business.max_nodes must be at least 1".to_string(),
            ));
        }
        Ok(())
    }
}

const FIRST_NAMES: &[&str] = &[
    "Ava", "Liam", "Mara", "Tomas", "Priya", "Chen", "Fatima", "Diego", "Hana", "Omar",
];
const LAST_NAMES: &[&str] = &[
    "Stone",
    "Reyes",
    "Ellison",
    "Okafor",
    "Lindqvist",
    "Marsh",
    "Petrov",
    "Garcia",
    "Novak",
    "Kim",
];
const CITIES: &[&str] = &["Lisbon", "Porto", "Berlin", "Austin", "Oslo", "Kyoto"];
const PRODUCT_ADJ: &[&str] = &[
    "Artisan", "Everyday", "Pro", "Compact", "Heritage", "Bright",
];
const PRODUCT_NOUN: &[&str] = &[
    "Chair", "Lamp", "Desk", "Mug", "Shelf", "Clock", "Vase", "Rug",
];
const SUPPLIER_NAMES: &[&str] = &[
    "Northwind Traders",
    "Acme Parts",
    "Harbor Supply",
    "Bluefin Goods",
    "Cedar & Co",
    "Lakeside Wholesale",
];
const CARRIERS: &[&str] = &["SwiftPost", "BlueArrow", "TransGlobal"];
const APPROVERS: &[&str] = &["D. Manager", "A. Director", "S. Controller"];

fn money(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn node(label: &str, props: BTreeMap<String, serde_json::Value>) -> SynthNode {
    let mut props = props;
    props.insert("_synthetic".to_string(), serde_json::Value::Bool(true));
    SynthNode {
        labels: vec![label.to_string()],
        props,
    }
}

fn rel(
    rel_type: &str,
    source_uid: String,
    target_uid: String,
    props: BTreeMap<String, serde_json::Value>,
) -> SynthRel {
    let mut props = props;
    props.insert("_synthetic".to_string(), serde_json::Value::Bool(true));
    SynthRel {
        rel_type: rel_type.to_string(),
        source_uid,
        target_uid,
        props,
    }
}

fn prop_map(pairs: &[(&str, serde_json::Value)]) -> BTreeMap<String, serde_json::Value> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

struct Catalog {
    customer_uids: Vec<String>,
    product_uids: Vec<String>,
    product_prices: Vec<f64>,
    supplier_uids: Vec<String>,
    supplier_leads: Vec<u32>,
    on_hand: Vec<i64>,
    reorder_point: Vec<i64>,
    open_po: Vec<bool>,
}

/// Deliveries scheduled for a future simulation day.
struct PendingDelivery {
    arrival_day: u32,
    po_uid: String,
    product_idx: usize,
    qty: i64,
}

fn build_catalog(
    rng: &mut StdRng,
    config: &BusinessConfig,
    nodes: &mut Vec<SynthNode>,
    rels: &mut Vec<SynthRel>,
) -> Catalog {
    let mut customer_uids = Vec::with_capacity(config.customers);
    for i in 0..config.customers {
        let uid = format!("customer-{:04}", i + 1);
        let name = format!(
            "{} {}",
            FIRST_NAMES[rng.random_range(0..FIRST_NAMES.len())],
            LAST_NAMES[rng.random_range(0..LAST_NAMES.len())]
        );
        nodes.push(node(
            "Customer",
            prop_map(&[
                ("uid", serde_json::json!(uid)),
                ("name", serde_json::json!(name)),
                (
                    "city",
                    serde_json::json!(CITIES[rng.random_range(0..CITIES.len())]),
                ),
                (
                    "tier",
                    serde_json::json!(if rng.random_bool(0.25) {
                        "premium"
                    } else {
                        "standard"
                    }),
                ),
            ]),
        ));
        customer_uids.push(uid);
    }

    let mut product_uids = Vec::with_capacity(config.products);
    let mut product_prices = Vec::with_capacity(config.products);
    let mut on_hand = Vec::with_capacity(config.products);
    let mut reorder_point = Vec::with_capacity(config.products);
    for i in 0..config.products {
        let uid = format!("product-{:04}", i + 1);
        let price = money(rng.random_range(5.0..200.0));
        let name = format!(
            "{} {} {}",
            PRODUCT_ADJ[rng.random_range(0..PRODUCT_ADJ.len())],
            PRODUCT_NOUN[rng.random_range(0..PRODUCT_NOUN.len())],
            i + 1
        );
        nodes.push(node(
            "Product",
            prop_map(&[
                ("uid", serde_json::json!(uid)),
                ("name", serde_json::json!(name)),
                ("sku", serde_json::json!(format!("SKU-{:05}", i + 1))),
                ("unit_price", serde_json::json!(price)),
            ]),
        ));
        let stock = rng.random_range(20..100);
        let reorder = 15i64;
        let inv_uid = format!("inv-{:04}", i + 1);
        nodes.push(node(
            "InventoryLevel",
            prop_map(&[
                ("uid", serde_json::json!(inv_uid)),
                ("on_hand", serde_json::json!(stock)),
                ("reorder_point", serde_json::json!(reorder)),
            ]),
        ));
        rels.push(rel("TRACKS", inv_uid, uid.clone(), BTreeMap::new()));
        product_uids.push(uid);
        product_prices.push(price);
        on_hand.push(stock);
        reorder_point.push(reorder);
    }

    let mut supplier_uids = Vec::with_capacity(config.suppliers);
    let mut supplier_leads = Vec::with_capacity(config.suppliers);
    for i in 0..config.suppliers {
        let uid = format!("supplier-{:04}", i + 1);
        let lead = rng.random_range(1..=5);
        nodes.push(node(
            "Supplier",
            prop_map(&[
                ("uid", serde_json::json!(uid)),
                (
                    "name",
                    serde_json::json!(SUPPLIER_NAMES[i % SUPPLIER_NAMES.len()].trim()),
                ),
                ("lead_days", serde_json::json!(lead)),
            ]),
        ));
        supplier_uids.push(uid);
        supplier_leads.push(lead);
    }

    Catalog {
        customer_uids,
        product_uids,
        product_prices,
        supplier_uids,
        supplier_leads,
        on_hand,
        reorder_point,
        open_po: vec![false; config.products],
    }
}

struct Counters {
    order_seq: usize,
    po_seq: usize,
    approval_seq: usize,
    quote_seq: usize,
    delivery_seq: usize,
    shipment_seq: usize,
}

impl Counters {
    fn new() -> Self {
        Self {
            order_seq: 0,
            po_seq: 0,
            approval_seq: 0,
            quote_seq: 0,
            delivery_seq: 0,
            shipment_seq: 0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_orders(
    rng: &mut StdRng,
    config: &BusinessConfig,
    catalog: &mut Catalog,
    nodes: &mut Vec<SynthNode>,
    rels: &mut Vec<SynthRel>,
    counters: &mut Counters,
    day: u32,
    budget_ok: &mut bool,
) {
    for _ in 0..config.orders_per_day {
        if nodes.len() >= config.max_nodes {
            *budget_ok = false;
            return;
        }
        counters.order_seq += 1;
        let order_uid = format!("order-{:06}", counters.order_seq);
        let customer = &catalog.customer_uids[rng.random_range(0..catalog.customer_uids.len())];
        let line_count = rng.random_range(1..=3);
        let mut total = 0.0;
        let mut lines: Vec<(usize, i64)> = Vec::with_capacity(line_count);
        for _ in 0..line_count {
            let product_idx = rng.random_range(0..catalog.product_uids.len());
            let qty = rng.random_range(1..=5);
            total += catalog.product_prices[product_idx] * qty as f64;
            catalog.on_hand[product_idx] = (catalog.on_hand[product_idx] - qty).max(0);
            lines.push((product_idx, qty));
        }
        // The horizon tail stays open/fulfilled; older orders shipped.
        let (status, ships) = if day + 1 < config.days {
            ("shipped", true)
        } else if day < config.days {
            ("fulfilled", false)
        } else {
            ("open", false)
        };
        nodes.push(node(
            "CustomerOrder",
            prop_map(&[
                ("uid", serde_json::json!(order_uid)),
                ("day", serde_json::json!(day)),
                ("status", serde_json::json!(status)),
                ("total", serde_json::json!(money(total))),
            ]),
        ));
        rels.push(rel(
            "PLACED",
            customer.clone(),
            order_uid.clone(),
            prop_map(&[("day", serde_json::json!(day))]),
        ));
        for (product_idx, qty) in lines {
            rels.push(rel(
                "CONTAINS",
                order_uid.clone(),
                catalog.product_uids[product_idx].clone(),
                prop_map(&[
                    ("qty", serde_json::json!(qty)),
                    (
                        "unit_price",
                        serde_json::json!(catalog.product_prices[product_idx]),
                    ),
                ]),
            ));
        }
        if ships {
            if nodes.len() >= config.max_nodes {
                *budget_ok = false;
                return;
            }
            counters.shipment_seq += 1;
            let ship_uid = format!("ship-{:06}", counters.shipment_seq);
            let ship_day = day + 1;
            nodes.push(node(
                "Shipment",
                prop_map(&[
                    ("uid", serde_json::json!(ship_uid)),
                    ("day", serde_json::json!(ship_day)),
                    (
                        "carrier",
                        serde_json::json!(CARRIERS[rng.random_range(0..CARRIERS.len())]),
                    ),
                    (
                        "tracking",
                        serde_json::json!(format!(
                            "TRK-{:06}-{}",
                            counters.shipment_seq, config.seed
                        )),
                    ),
                ]),
            ));
            rels.push(rel(
                "FULFILLED_BY",
                order_uid,
                ship_uid,
                prop_map(&[("day", serde_json::json!(ship_day))]),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_procurement(
    rng: &mut StdRng,
    config: &BusinessConfig,
    catalog: &mut Catalog,
    nodes: &mut Vec<SynthNode>,
    rels: &mut Vec<SynthRel>,
    counters: &mut Counters,
    pending: &mut Vec<PendingDelivery>,
    day: u32,
    budget_ok: &mut bool,
) {
    for product_idx in 0..catalog.product_uids.len() {
        if catalog.on_hand[product_idx] >= catalog.reorder_point[product_idx]
            || catalog.open_po[product_idx]
        {
            continue;
        }
        if nodes.len() >= config.max_nodes {
            *budget_ok = false;
            return;
        }
        counters.po_seq += 1;
        let po_uid = format!("po-{:04}", counters.po_seq);
        let qty = (60 - catalog.on_hand[product_idx]).max(10);

        // RFQ round: up to 3 distinct suppliers quote, cheapest wins.
        let supplier_count = catalog.supplier_uids.len();
        let rounds = supplier_count.min(1 + rng.random_range(0..3));
        let mut picked: BTreeSet<usize> = BTreeSet::new();
        while picked.len() < rounds {
            picked.insert(rng.random_range(0..supplier_count));
        }
        let mut best: Option<(usize, f64)> = None;
        let mut quotes: Vec<(String, usize, f64)> = Vec::new();
        for supplier_idx in picked {
            counters.quote_seq += 1;
            let quote_uid = format!("quote-{:06}", counters.quote_seq);
            let list = catalog.product_prices[product_idx];
            let quoted = money(list * rng.random_range(0.9..1.15));
            if best.map(|(_, price)| quoted < price).unwrap_or(true) {
                best = Some((supplier_idx, quoted));
            }
            quotes.push((quote_uid, supplier_idx, quoted));
        }
        let (winner_idx, winner_price) = best.unwrap_or((0, catalog.product_prices[product_idx]));
        let total = money(winner_price * qty as f64);
        for (quote_uid, supplier_idx, quoted) in &quotes {
            if nodes.len() >= config.max_nodes {
                *budget_ok = false;
                return;
            }
            let accepted = *supplier_idx == winner_idx;
            nodes.push(node(
                "Quotation",
                prop_map(&[
                    ("uid", serde_json::json!(quote_uid)),
                    ("quoted_price", serde_json::json!(quoted)),
                    (
                        "lead_days",
                        serde_json::json!(catalog.supplier_leads[*supplier_idx]),
                    ),
                    ("accepted", serde_json::json!(accepted)),
                ]),
            ));
            rels.push(rel(
                "RFQ_SENT",
                po_uid.clone(),
                catalog.supplier_uids[*supplier_idx].clone(),
                prop_map(&[("day", serde_json::json!(day))]),
            ));
            rels.push(rel(
                "QUOTED",
                catalog.supplier_uids[*supplier_idx].clone(),
                quote_uid.clone(),
                BTreeMap::new(),
            ));
            rels.push(rel(
                "FOR_PRODUCT",
                quote_uid.clone(),
                catalog.product_uids[product_idx].clone(),
                BTreeMap::new(),
            ));
            if accepted {
                rels.push(rel(
                    "BASED_ON",
                    po_uid.clone(),
                    quote_uid.clone(),
                    BTreeMap::new(),
                ));
            }
        }

        // Approval chain: level 1 always, level 2 above the threshold.
        let needs_l2 = total > 500.0;
        let mut approved = true;
        for level in 1..=(if needs_l2 { 2 } else { 1 }) {
            if nodes.len() >= config.max_nodes {
                *budget_ok = false;
                return;
            }
            counters.approval_seq += 1;
            let decision = if rng.random_bool(0.92) {
                "approved"
            } else {
                approved = false;
                "rejected"
            };
            let appr_uid = format!("appr-{:06}", counters.approval_seq);
            nodes.push(node(
                "Approval",
                prop_map(&[
                    ("uid", serde_json::json!(appr_uid)),
                    ("level", serde_json::json!(level)),
                    (
                        "approver",
                        serde_json::json!(APPROVERS[rng.random_range(0..APPROVERS.len())]),
                    ),
                    ("decision", serde_json::json!(decision)),
                    ("day", serde_json::json!(day)),
                ]),
            ));
            rels.push(rel("REVIEWS", appr_uid, po_uid.clone(), BTreeMap::new()));
            if !approved {
                break;
            }
        }

        let arrival_day = day + catalog.supplier_leads[winner_idx].max(1);
        let status = if !approved {
            "rejected"
        } else if arrival_day <= config.days {
            "received"
        } else {
            "approved"
        };
        nodes.push(node(
            "PurchaseOrder",
            prop_map(&[
                ("uid", serde_json::json!(po_uid)),
                ("day", serde_json::json!(day)),
                ("status", serde_json::json!(status)),
                ("total", serde_json::json!(total)),
            ]),
        ));
        rels.push(rel(
            "ORDERS",
            po_uid.clone(),
            catalog.product_uids[product_idx].clone(),
            prop_map(&[("qty", serde_json::json!(qty))]),
        ));
        if approved {
            catalog.open_po[product_idx] = true;
            if arrival_day <= config.days {
                pending.push(PendingDelivery {
                    arrival_day,
                    po_uid,
                    product_idx,
                    qty,
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn receive_deliveries(
    catalog: &mut Catalog,
    nodes: &mut Vec<SynthNode>,
    rels: &mut Vec<SynthRel>,
    counters: &mut Counters,
    pending: &mut Vec<PendingDelivery>,
    day: u32,
    max_nodes: usize,
    budget_ok: &mut bool,
) {
    let mut still_pending = Vec::with_capacity(pending.len());
    for delivery in pending.drain(..) {
        if delivery.arrival_day != day {
            still_pending.push(delivery);
            continue;
        }
        if nodes.len() >= max_nodes {
            *budget_ok = false;
            still_pending.push(delivery);
            continue;
        }
        counters.delivery_seq += 1;
        let delivery_uid = format!("delivery-{:04}", counters.delivery_seq);
        catalog.on_hand[delivery.product_idx] += delivery.qty;
        catalog.open_po[delivery.product_idx] = false;
        nodes.push(node(
            "Delivery",
            prop_map(&[
                ("uid", serde_json::json!(delivery_uid)),
                ("day", serde_json::json!(day)),
                ("received_complete", serde_json::json!(true)),
            ]),
        ));
        rels.push(rel(
            "FULFILLS",
            delivery_uid.clone(),
            delivery.po_uid,
            prop_map(&[("day", serde_json::json!(day))]),
        ));
        rels.push(rel(
            "RESTOCKS",
            delivery_uid,
            catalog.product_uids[delivery.product_idx].clone(),
            prop_map(&[("qty", serde_json::json!(delivery.qty))]),
        ));
    }
    *pending = still_pending;
}

/// Generate the NorthWind PLUS business dataset. Deterministic: the same
/// config always yields the same bytes. When the node budget runs out, day
/// simulation stops early and the dataset notes the truncation day.
pub fn generate_business_dataset(config: &BusinessConfig) -> Result<SynthDataset, SynthError> {
    config.validate()?;
    let mut rng = StdRng::seed_from_u64(config.seed);
    let mut nodes: Vec<SynthNode> = Vec::new();
    let mut rels: Vec<SynthRel> = Vec::new();
    let mut notes = vec![
        format!(
            "northwind-plus template: seed {}, {} days, {} customers, {} products, {} suppliers, {} orders/day",
            config.seed,
            config.days,
            config.customers,
            config.products,
            config.suppliers,
            config.orders_per_day
        ),
        "Six processes simulated per day: customer orders, inventory review with purchase orders, multi-level approvals, supplier quotations, deliveries with restock, fulfillment with shipment tracking.".to_string(),
        "Approvals resolve same-day and purchase orders carry their final status at creation; day properties keep the chronology for replay.".to_string(),
    ];

    let mut catalog = build_catalog(&mut rng, config, &mut nodes, &mut rels);
    let mut counters = Counters::new();
    let mut pending: Vec<PendingDelivery> = Vec::new();
    let mut budget_ok = true;

    for day in 1..=config.days {
        if !budget_ok {
            break;
        }
        receive_deliveries(
            &mut catalog,
            &mut nodes,
            &mut rels,
            &mut counters,
            &mut pending,
            day,
            config.max_nodes,
            &mut budget_ok,
        );
        if !budget_ok {
            notes.push(format!("Truncated at day {}: max_nodes budget reached; relationships keep only edges whose endpoints survived.", day));
            break;
        }
        simulate_orders(
            &mut rng,
            config,
            &mut catalog,
            &mut nodes,
            &mut rels,
            &mut counters,
            day,
            &mut budget_ok,
        );
        if !budget_ok {
            notes.push(format!("Truncated at day {}: max_nodes budget reached; relationships keep only edges whose endpoints survived.", day));
            break;
        }
        simulate_procurement(
            &mut rng,
            config,
            &mut catalog,
            &mut nodes,
            &mut rels,
            &mut counters,
            &mut pending,
            day,
            &mut budget_ok,
        );
        if !budget_ok {
            notes.push(format!("Truncated at day {}: max_nodes budget reached; relationships keep only edges whose endpoints survived.", day));
            break;
        }
    }

    // Hard cap guarantee: keep the first max_nodes (deterministic order) and
    // drop edges whose endpoints did not survive.
    if nodes.len() > config.max_nodes {
        notes.push(format!(
            "Truncated to {} of {} nodes: static catalog exceeded max_nodes; relationships keep only edges whose endpoints survived.",
            config.max_nodes,
            nodes.len()
        ));
        nodes.truncate(config.max_nodes);
    }
    let kept: BTreeSet<&str> = nodes
        .iter()
        .filter_map(|n| n.props.get("uid").and_then(|v| v.as_str()))
        .collect();
    let rel_count_before = rels.len();
    rels.retain(|r| kept.contains(r.source_uid.as_str()) && kept.contains(r.target_uid.as_str()));
    if rels.len() != rel_count_before {
        notes.push(format!(
            "Dropped {} relationship(s) whose endpoints fell outside the node budget.",
            rel_count_before - rels.len()
        ));
    }

    let mut per_label: BTreeMap<String, u64> = BTreeMap::new();
    for n in &nodes {
        if let Some(label) = n.labels.first() {
            *per_label.entry(label.clone()).or_insert(0) += 1;
        }
    }
    let mut per_type: BTreeMap<String, u64> = BTreeMap::new();
    for r in &rels {
        *per_type.entry(r.rel_type.clone()).or_insert(0) += 1;
    }
    Ok(SynthDataset {
        stats: SynthStats {
            node_count: nodes.len(),
            rel_count: rels.len(),
            per_label,
            per_type,
            edge_cases_applied: Vec::new(),
        },
        nodes,
        rels,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn small_config() -> BusinessConfig {
        BusinessConfig {
            seed: 7,
            days: 30,
            customers: 5,
            products: 3,
            suppliers: 2,
            orders_per_day: 5,
            max_nodes: 50_000,
        }
    }

    fn node_uids(dataset: &SynthDataset) -> HashSet<String> {
        dataset
            .nodes
            .iter()
            .filter_map(|n| {
                n.props
                    .get("uid")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
            })
            .collect()
    }

    #[test]
    fn test_business_is_deterministic_per_seed() {
        let config = small_config();
        let a = generate_business_dataset(&config).unwrap();
        let b = generate_business_dataset(&config).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
        let mut other = small_config();
        other.seed = 8;
        let c = generate_business_dataset(&other).unwrap();
        assert_ne!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&c).unwrap()
        );
    }

    #[test]
    fn test_business_covers_all_six_processes() {
        let dataset = generate_business_dataset(&small_config()).unwrap();
        let labels: BTreeSet<&str> = dataset
            .nodes
            .iter()
            .filter_map(|n| n.labels.first().map(String::as_str))
            .collect();
        for expected in [
            "Customer",
            "CustomerOrder",
            "Product",
            "InventoryLevel",
            "Supplier",
            "PurchaseOrder",
            "Approval",
            "Quotation",
            "Delivery",
            "Shipment",
        ] {
            assert!(labels.contains(expected), "missing label {}", expected);
        }
        let types: BTreeSet<&str> = dataset.rels.iter().map(|r| r.rel_type.as_str()).collect();
        for expected in [
            "PLACED",
            "CONTAINS",
            "TRACKS",
            "ORDERS",
            "RFQ_SENT",
            "QUOTED",
            "FOR_PRODUCT",
            "BASED_ON",
            "REVIEWS",
            "FULFILLS",
            "RESTOCKS",
            "FULFILLED_BY",
        ] {
            assert!(types.contains(expected), "missing rel type {}", expected);
        }
    }

    #[test]
    fn test_business_uids_are_unique_and_endpoints_resolve() {
        let dataset = generate_business_dataset(&small_config()).unwrap();
        let uids = node_uids(&dataset);
        assert_eq!(uids.len(), dataset.nodes.len());
        for node in &dataset.nodes {
            assert_eq!(
                node.props.get("_synthetic"),
                Some(&serde_json::Value::Bool(true))
            );
        }
        for rel in &dataset.rels {
            assert!(
                uids.contains(&rel.source_uid),
                "dangling {}",
                rel.source_uid
            );
            assert!(
                uids.contains(&rel.target_uid),
                "dangling {}",
                rel.target_uid
            );
            assert_eq!(
                rel.props.get("_synthetic"),
                Some(&serde_json::Value::Bool(true))
            );
        }
    }

    #[test]
    fn test_business_rejects_bad_config() {
        let mut config = small_config();
        config.days = 0;
        assert!(generate_business_dataset(&config).is_err());
        let mut config = small_config();
        config.suppliers = 0;
        assert!(generate_business_dataset(&config).is_err());
        let mut config = small_config();
        config.max_nodes = 0;
        assert!(generate_business_dataset(&config).is_err());
    }

    #[test]
    fn test_business_truncation_keeps_integrity_and_notes_it() {
        let mut config = small_config();
        config.max_nodes = 12;
        let dataset = generate_business_dataset(&config).unwrap();
        assert!(dataset.nodes.len() <= 12);
        assert!(dataset.notes.iter().any(|n| n.contains("Truncated")));
        let uids = node_uids(&dataset);
        for rel in &dataset.rels {
            assert!(uids.contains(&rel.source_uid));
            assert!(uids.contains(&rel.target_uid));
        }
    }
}
