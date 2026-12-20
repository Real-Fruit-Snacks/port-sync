//! The VPN adapter picker in the status window: what its button says and what its menu lists.

use crate::platform::Adapter;

/// One menu line: what it says (a tab right-aligns the state) and the `adapter` value it saves.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub adapter: String,
    pub checked: bool,
}

pub const NO_ADAPTER: &str = "No adapter (don't wait, don't bind)";

pub fn label(configured: &str) -> String {
    format!("VPN adapter: {}", if configured.is_empty() { "none" } else { configured })
}

/// The connected adapters in Windows' order, then the configured one if it isn't connected,
/// then "No adapter". Disconnected adapters are left out: Wi-Fi Direct and Bluetooth would
/// crowd the list.
pub fn items(adapters: &[Adapter], configured: &str) -> Vec<Item> {
    let chosen = |name: &str| !configured.is_empty() && name.to_lowercase() == configured.to_lowercase();
    let mut list: Vec<Item> = adapters
        .iter()
        .filter(|a| a.up)
        .map(|a| Item { label: format!("{}\tconnected", a.name), adapter: a.name.clone(), checked: chosen(&a.name) })
        .collect();
    if !configured.is_empty() && !list.iter().any(|i| i.checked) {
        list.push(Item { label: format!("{}\tnot connected", configured), adapter: configured.to_string(), checked: true });
    }
    list.push(Item { label: NO_ADAPTER.into(), adapter: String::new(), checked: configured.is_empty() });
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Adapter;

    fn up(name: &str) -> Adapter {
        Adapter { name: name.into(), up: true }
    }

    fn labels(items: &[Item]) -> Vec<(&str, &str, bool)> {
        items.iter().map(|i| (i.label.as_str(), i.adapter.as_str(), i.checked)).collect()
    }

    #[test]
    fn connected_adapters_come_first_and_the_choice_is_checked() {
        let list = [up("Wi-Fi"), up("wt0"), up("ProTUN")];
        assert_eq!(
            labels(&items(&list, "ProTUN")),
            [
                ("Wi-Fi\tconnected", "Wi-Fi", false),
                ("wt0\tconnected", "wt0", false),
                ("ProTUN\tconnected", "ProTUN", true),
                ("No adapter (don't wait, don't bind)", "", false),
            ]
        );
    }

    #[test]
    fn a_disconnected_choice_is_still_listed() {
        let list = [up("Wi-Fi"), Adapter { name: "Ethernet".into(), up: false }];
        assert_eq!(
            labels(&items(&list, "ProTUN")),
            [
                ("Wi-Fi\tconnected", "Wi-Fi", false),
                ("ProTUN\tnot connected", "ProTUN", true),
                ("No adapter (don't wait, don't bind)", "", false),
            ]
        );
    }

    #[test]
    fn case_differences_do_not_duplicate_or_uncheck() {
        let list = [up("ProTUN")];
        assert_eq!(
            labels(&items(&list, "protun")),
            [("ProTUN\tconnected", "ProTUN", true), ("No adapter (don't wait, don't bind)", "", false)]
        );
    }

    #[test]
    fn no_adapter_is_checked_when_none_is_set() {
        let list = [up("ProTUN")];
        assert_eq!(labels(&items(&list, "")), [("ProTUN\tconnected", "ProTUN", false), ("No adapter (don't wait, don't bind)", "", true)]);
    }

    #[test]
    fn button_labels() {
        assert_eq!(label("ProTUN"), "VPN adapter: ProTUN");
        assert_eq!(label(""), "VPN adapter: none");
    }
}
