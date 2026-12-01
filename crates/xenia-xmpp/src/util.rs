//! Small helpers shared by the protocol modules.

use minidom::Element;

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A fresh stanza id: random, so it can't be guessed or collide across devices.
pub(crate) fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(crate) fn to_xml(element: &Element) -> String {
    let mut out = Vec::new();
    if element.write_to(&mut out).is_err() {
        return String::new();
    }
    String::from_utf8(out).unwrap_or_default()
}

pub(crate) fn from_xml(text: &str) -> Option<Element> {
    text.parse().ok()
}

/// The first payload named `name` in `ns`, parsed as `T`. Malformed payloads count as absent.
pub(crate) fn payload<T: TryFrom<Element>>(payloads: &[Element], name: &str, ns: &str) -> Option<T> {
    payloads.iter().find(|p| p.is(name, ns)).and_then(|p| T::try_from(p.clone()).ok())
}

/// Sets an attribute without a namespace; names that aren't valid XML names are skipped.
pub(crate) fn set_attr(element: &mut Element, name: &str, value: &str) {
    if let Ok(name) = minidom::rxml::NcName::try_from(name) {
        element.set_attr(minidom::rxml::Namespace::NONE, name, value);
    }
}

pub(crate) fn has_payload(payloads: &[Element], name: &str, ns: &str) -> bool {
    payloads.iter().any(|p| p.is(name, ns))
}

/// A timestamp from someone else: in the future means a wrong clock, so it's taken as now.
pub(crate) fn sane_timestamp(ms: Option<i64>, now: i64) -> i64 {
    match ms {
        Some(ms) if ms <= now + 60_000 && ms > 0 => ms,
        _ => now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_timestamps_become_now() {
        assert_eq!(sane_timestamp(Some(5_000_000), 1_000), 1_000);
        assert_eq!(sane_timestamp(Some(500), 1_000), 500);
        assert_eq!(sane_timestamp(None, 1_000), 1_000);
        assert_eq!(sane_timestamp(Some(-5), 1_000), 1_000);
    }

    #[test]
    fn xml_round_trips() {
        let element: Element = "<a xmlns='urn:x' b='c'><d/></a>".parse().expect("parses");
        assert_eq!(from_xml(&to_xml(&element)), Some(element));
    }
}
