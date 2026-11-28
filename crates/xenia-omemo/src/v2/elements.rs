//! OMEMO 2's XML (XEP-0384 §5): the device list, the bundle and the `<encrypted>` element,
//! all in `urn:xmpp:omemo:2`. Parsing is strict about what the protocol needs and ignores
//! attributes it does not use (such as device labels).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use xmpp_parsers::jid::BareJid;
use xmpp_parsers::minidom::Element;

use super::keys::{KEY_LEN, SIGNATURE_LEN};
use crate::bundle::MAX_BUNDLE_PREKEYS;
use crate::error::{OmemoError, Result};

/// OMEMO 2's namespace.
pub const NS: &str = "urn:xmpp:omemo:2";
/// The PEP node a device list is published on, as the single item `current`.
pub const DEVICES_NODE: &str = "urn:xmpp:omemo:2:devices";
/// The PEP node bundles are published on, one item per device, the item id being the
/// device id.
pub const BUNDLES_NODE: &str = "urn:xmpp:omemo:2:bundles";

/// An attribute name; only called with the protocol's own, valid names.
pub(crate) fn attr_name(name: &'static str) -> xmpp_parsers::minidom::rxml::NcName {
    xmpp_parsers::minidom::rxml::NcName::try_from(name).expect("a valid attribute name")
}

fn base64(text: &str, what: &'static str) -> Result<Vec<u8>> {
    let text: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    STANDARD.decode(text).map_err(|_| OmemoError::Malformed(what))
}

fn device_id(element: &Element, name: &str, what: &'static str) -> Result<u32> {
    let id: u32 = element.attr(name).and_then(|id| id.parse().ok()).ok_or(OmemoError::Malformed(what))?;
    if id == 0 || id > 0x7FFF_FFFF {
        return Err(OmemoError::Malformed(what));
    }
    Ok(id)
}

fn text_element(name: &str, bytes: &[u8]) -> Element {
    Element::builder(name, NS).append(STANDARD.encode(bytes)).build()
}

/// The most device ids read from one list; the rest are ignored. Far more than any account
/// has, and the XMPP layer keeps fewer still.
const MAX_LISTED_DEVICES: usize = 1024;

/// An account's OMEMO 2 device list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeviceList {
    /// The device ids, in the order published.
    pub devices: Vec<u32>,
}

impl TryFrom<Element> for DeviceList {
    type Error = OmemoError;

    fn try_from(element: Element) -> Result<Self> {
        if !element.is("devices", NS) {
            return Err(OmemoError::Malformed("not an OMEMO 2 device list"));
        }
        let mut devices = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for child in element.children().filter(|child| child.is("device", NS)) {
            if devices.len() == MAX_LISTED_DEVICES {
                break;
            }
            // One bad entry does not hide the others.
            if let Ok(id) = device_id(child, "id", "device id")
                && seen.insert(id)
            {
                devices.push(id);
            }
        }
        Ok(Self { devices })
    }
}

impl From<DeviceList> for Element {
    fn from(list: DeviceList) -> Self {
        Element::builder("devices", NS)
            .append_all(
                list.devices
                    .iter()
                    .map(|id| Element::builder("device", NS).attr(attr_name("id"), id.to_string()).build()),
            )
            .build()
    }
}

/// A device's OMEMO 2 bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    /// The signed prekey's id.
    pub spk_id: u32,
    /// The signed prekey, a Curve25519 public key.
    pub spk: [u8; KEY_LEN],
    /// The identity key's Ed25519 signature over `spk`.
    pub spks: [u8; SIGNATURE_LEN],
    /// The identity key, in Ed25519 form.
    pub ik: [u8; KEY_LEN],
    /// The one-time prekeys and their ids.
    pub prekeys: Vec<(u32, [u8; KEY_LEN])>,
}

impl TryFrom<Element> for Bundle {
    type Error = OmemoError;

    fn try_from(element: Element) -> Result<Self> {
        if !element.is("bundle", NS) {
            return Err(OmemoError::Malformed("not an OMEMO 2 bundle"));
        }
        let child = |name: &str, what: &'static str| element.get_child(name, NS).ok_or(OmemoError::Malformed(what));
        let fixed = |bytes: Vec<u8>, what: &'static str| -> Result<[u8; KEY_LEN]> {
            bytes.try_into().map_err(|_| OmemoError::Malformed(what))
        };
        let spk = child("spk", "bundle without spk")?;
        let spk_id: u32 = spk.attr("id").and_then(|id| id.parse().ok()).ok_or(OmemoError::Malformed("spk id"))?;
        let spks = base64(&child("spks", "bundle without spks")?.text(), "spks")?
            .try_into()
            .map_err(|_| OmemoError::Malformed("spks length"))?;
        let prekeys_element = child("prekeys", "bundle without prekeys")?;
        let mut prekeys = Vec::new();
        for pk in prekeys_element.children().filter(|c| c.is("pk", NS)) {
            if prekeys.len() == MAX_BUNDLE_PREKEYS {
                return Err(OmemoError::TooLarge("bundle prekeys"));
            }
            let id: u32 = pk.attr("id").and_then(|id| id.parse().ok()).ok_or(OmemoError::Malformed("pk id"))?;
            prekeys.push((id, fixed(base64(&pk.text(), "pk")?, "pk length")?));
        }
        Ok(Self {
            spk_id,
            spk: fixed(base64(&spk.text(), "spk")?, "spk length")?,
            spks,
            ik: fixed(base64(&child("ik", "bundle without ik")?.text(), "ik")?, "ik length")?,
            prekeys,
        })
    }
}

impl From<Bundle> for Element {
    fn from(bundle: Bundle) -> Self {
        Element::builder("bundle", NS)
            .append(
                Element::builder("spk", NS)
                    .attr(attr_name("id"), bundle.spk_id.to_string())
                    .append(STANDARD.encode(bundle.spk)),
            )
            .append(text_element("spks", &bundle.spks))
            .append(text_element("ik", &bundle.ik))
            .append(
                Element::builder("prekeys", NS)
                    .append_all(bundle.prekeys.iter().map(|(id, key)| {
                        Element::builder("pk", NS)
                            .attr(attr_name("id"), id.to_string())
                            .append(STANDARD.encode(key))
                            .build()
                    }))
                    .build(),
            )
            .build()
    }
}

/// One device's key element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    /// The receiving device.
    pub rid: u32,
    /// The data is an `OMEMOKeyExchange` (a session starts) rather than an
    /// `OMEMOAuthenticatedMessage`.
    pub kex: bool,
    /// The protobuf bytes.
    pub data: Vec<u8>,
}

/// The keys for one account's devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keys {
    /// The account.
    pub jid: BareJid,
    /// Its devices' keys.
    pub keys: Vec<Key>,
}

/// An `<encrypted xmlns='urn:xmpp:omemo:2'>` element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encrypted {
    /// The sending device.
    pub sid: u32,
    /// The keys, grouped by account.
    pub keys: Vec<Keys>,
    /// The encrypted SCE envelope; `None` for an empty OMEMO message.
    pub payload: Option<Vec<u8>>,
}

impl Encrypted {
    /// The key for one device of one account.
    pub fn key_for(&self, jid: &BareJid, device_id: u32) -> Option<&Key> {
        self.keys.iter().filter(|keys| keys.jid == *jid).flat_map(|keys| &keys.keys).find(|key| key.rid == device_id)
    }

    /// How many key elements the message carries.
    pub fn key_count(&self) -> usize {
        self.keys.iter().map(|keys| keys.keys.len()).sum()
    }
}

/// The most key elements read from one message, so a hostile one costs little.
const MAX_KEYS: usize = 10_000;

impl TryFrom<Element> for Encrypted {
    type Error = OmemoError;

    fn try_from(element: Element) -> Result<Self> {
        if !element.is("encrypted", NS) {
            return Err(OmemoError::Malformed("not an OMEMO 2 element"));
        }
        let header = element.get_child("header", NS).ok_or(OmemoError::Malformed("no header"))?;
        let sid = device_id(header, "sid", "sid")?;
        let mut groups: Vec<Keys> = Vec::new();
        let mut count = 0;
        for keys in header.children().filter(|c| c.is("keys", NS)) {
            let jid = keys
                .attr("jid")
                .and_then(|jid| BareJid::new(jid).ok())
                .ok_or(OmemoError::Malformed("keys without a valid jid"))?;
            let mut parsed = Vec::new();
            for key in keys.children().filter(|c| c.is("key", NS)) {
                count += 1;
                if count > MAX_KEYS {
                    return Err(OmemoError::TooLarge("too many keys"));
                }
                let kex = match key.attr("kex") {
                    None | Some("false" | "0") => false,
                    Some("true" | "1") => true,
                    Some(_) => return Err(OmemoError::Malformed("kex attribute")),
                };
                parsed.push(Key { rid: device_id(key, "rid", "rid")?, kex, data: base64(&key.text(), "key")? });
            }
            match groups.iter_mut().find(|group| group.jid == jid) {
                Some(group) => group.keys.extend(parsed),
                None => groups.push(Keys { jid, keys: parsed }),
            }
        }
        let payload = element.get_child("payload", NS).map(|p| base64(&p.text(), "payload")).transpose()?;
        Ok(Self { sid, keys: groups, payload })
    }
}

impl From<Encrypted> for Element {
    fn from(encrypted: Encrypted) -> Self {
        let header = Element::builder("header", NS).attr(attr_name("sid"), encrypted.sid.to_string()).append_all(
            encrypted.keys.iter().map(|group| {
                Element::builder("keys", NS)
                    .attr(attr_name("jid"), group.jid.to_string())
                    .append_all(group.keys.iter().map(|key| {
                        let element = Element::builder("key", NS).attr(attr_name("rid"), key.rid.to_string());
                        let element = if key.kex { element.attr(attr_name("kex"), "true") } else { element };
                        element.append(STANDARD.encode(&key.data)).build()
                    }))
                    .build()
            }),
        );
        let element = Element::builder("encrypted", NS).append(header.build());
        match encrypted.payload {
            Some(payload) => element.append(text_element("payload", &payload)).build(),
            None => element.build(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(xml: &str) -> Element {
        xml.parse().expect("well-formed")
    }

    // XEP-0384 v0.9.1, examples 2 and 3 (device list), with a label that is ignored.
    #[test]
    fn reads_the_xep_device_list_example() {
        let list = DeviceList::try_from(parse(
            "<devices xmlns='urn:xmpp:omemo:2'><device id='12345'/><device id='4223' label='Gajim on Ubuntu Linux'/>\
             <device id='0'/><device id='12345'/></devices>",
        ))
        .expect("parses");
        assert_eq!(list.devices, vec![12345, 4223]);
        let back = Element::from(list.clone());
        assert_eq!(DeviceList::try_from(back).expect("parses"), list);
    }

    #[test]
    fn huge_device_lists_are_read_up_to_a_bound() {
        let entries: String = (1..=5000).chain(1..=5000).map(|id| format!("<device id='{id}'/>")).collect();
        let list = DeviceList::try_from(parse(&format!("<devices xmlns='urn:xmpp:omemo:2'>{entries}</devices>")))
            .expect("parses");
        assert_eq!(list.devices, (1..=MAX_LISTED_DEVICES as u32).collect::<Vec<_>>());
    }

    #[test]
    fn reads_and_writes_encrypted_elements_grouped_by_account() {
        let xml = "<encrypted xmlns='urn:xmpp:omemo:2'><header sid='27183'>\
            <keys jid='juliet@capulet.lit'><key rid='31415'>AAE=</key><key kex='true' rid='12321'>AgM=</key></keys>\
            <keys jid='romeo@montague.lit'><key rid='1337'>BA==</key></keys></header>\
            <payload>BQY=</payload></encrypted>";
        let encrypted = Encrypted::try_from(parse(xml)).expect("parses");
        let juliet = BareJid::new("juliet@capulet.lit").expect("jid");
        assert_eq!(encrypted.sid, 27183);
        assert_eq!(encrypted.key_count(), 3);
        assert_eq!(encrypted.key_for(&juliet, 12321).map(|k| (k.kex, k.data.clone())), Some((true, vec![2, 3])));
        assert!(encrypted.key_for(&juliet, 1337).is_none(), "keys are per account");
        assert_eq!(encrypted.payload.as_deref(), Some(&[5u8, 6][..]));
        assert_eq!(Encrypted::try_from(Element::from(encrypted.clone())).expect("parses"), encrypted);
    }

    #[test]
    fn refuses_broken_elements() {
        assert!(Encrypted::try_from(parse("<encrypted xmlns='urn:xmpp:omemo:2'/>")).is_err());
        assert!(
            Encrypted::try_from(parse(
                "<encrypted xmlns='urn:xmpp:omemo:2'><header sid='1'><keys jid='a@b'><key rid='2' kex='maybe'>AA==</key></keys></header></encrypted>"
            ))
            .is_err()
        );
        assert!(Bundle::try_from(parse("<bundle xmlns='urn:xmpp:omemo:2'><spk id='1'>AAAA</spk></bundle>")).is_err());
    }
}
