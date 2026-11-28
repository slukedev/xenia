"""An OMEMO peer built on python-omemo with the oldmemo (OMEMO 0.3) and twomemo
(OMEMO 2) backends, the stack Gajim uses.

Driven by tests/interop.rs over stdin/stdout, one JSON object per line. PEP is
simulated in memory: the test hands over the Rust device's bundles and device lists,
and reads this peer's back. "version" is "0.3" or "2".

Requests and replies:
  {"cmd": "init", "jid": J}                                -> {"device_id", "bundle", "bundle_v2"}
  {"cmd": "peer", "jid", "device_id", "bundle", "bundle_v2"} -> {}
  {"cmd": "encrypt", "version", "to": J, "text": T}        -> {"xml"}
  {"cmd": "decrypt", "version", "from": J, "xml": X}       -> {"text", "device_id", "sent"}

OMEMO 2 plaintexts are SCE envelopes (XEP-0420): the peer wraps what it sends in one
and, on receipt, checks the affixes and returns the body. "sent" lists the elements
python-omemo sent on its own (for example the empty message that completes a session),
so the test can deliver them back. Errors come back as {"error": "..."}.
"""

import asyncio
import json
import sys
import xml.etree.ElementTree as ET

import random
import string
from xml.sax.saxutils import escape

import oldmemo
import oldmemo.etree
import omemo
import twomemo
import twomemo.etree
from omemo.storage import Just, Nothing, Storage
from omemo.types import TrustLevel

OLD = oldmemo.oldmemo.NAMESPACE
NEW = twomemo.twomemo.NAMESPACE
NAMESPACES = {"0.3": OLD, "2": NEW}
ETREE = {OLD: oldmemo.etree, NEW: twomemo.etree}
SCE = "urn:xmpp:sce:1"

BUNDLES = {}
DEVICE_LISTS = {}
SENT = []


class MemoryStorage(Storage):
    def __init__(self):
        super().__init__()
        self.data = {}

    async def _load(self, key):
        return Just(self.data[key]) if key in self.data else Nothing()

    async def _store(self, key, value):
        self.data[key] = value

    async def _delete(self, key):
        self.data.pop(key, None)


class Peer(omemo.SessionManager):
    own_jid = None

    @staticmethod
    async def _upload_bundle(bundle):
        etree = ETREE[bundle.namespace]
        BUNDLES[(bundle.namespace, bundle.bare_jid, bundle.device_id)] = etree.serialize_bundle(bundle)

    @staticmethod
    async def _download_bundle(namespace, bare_jid, device_id):
        element = BUNDLES.get((namespace, bare_jid, device_id))
        if element is None:
            raise omemo.BundleNotFound(f"no bundle for {bare_jid}/{device_id}")
        return ETREE[namespace].parse_bundle(element, bare_jid, device_id)

    @staticmethod
    async def _delete_bundle(namespace, device_id):
        BUNDLES.pop((namespace, Peer.own_jid, device_id), None)

    @staticmethod
    async def _upload_device_list(namespace, device_list):
        DEVICE_LISTS[(namespace, Peer.own_jid)] = dict(device_list)

    @staticmethod
    async def _download_device_list(namespace, bare_jid):
        return dict(DEVICE_LISTS.get((namespace, bare_jid), {}))

    async def _evaluate_custom_trust_level(self, device):
        return TrustLevel.TRUSTED if device.trust_level_name == "trusted" else TrustLevel.UNDECIDED

    async def _make_trust_decision(self, undecided, identifier):
        for device in undecided:
            await self.set_trust(device.bare_jid, device.identity_key, "trusted")

    @staticmethod
    async def _send_message(message, bare_jid):
        element = ETREE[message.namespace].serialize_message(message)
        SENT.append(ET.tostring(element, encoding="unicode"))


SESSION = None


def envelope(text, sender, recipient):
    padding = "".join(random.choice(string.ascii_letters) for _ in range(random.randrange(0, 200)))
    return (
        f"<envelope xmlns='{SCE}'><content><body xmlns='jabber:client'>{escape(text)}</body></content>"
        f"<rpad>{padding}</rpad><to jid='{recipient}'/><from jid='{sender}'/></envelope>"
    ).encode()


def open_envelope(plaintext, sender, recipient):
    root = ET.fromstring(plaintext.decode())
    if root.tag != f"{{{SCE}}}envelope":
        raise ValueError("not an envelope")
    if root.find(f"{{{SCE}}}rpad") is None:
        raise ValueError("no rpad")
    affix_from = root.find(f"{{{SCE}}}from")
    affix_to = root.find(f"{{{SCE}}}to")
    if affix_from is None or affix_from.get("jid").split("/")[0] != sender:
        raise ValueError("wrong from affix")
    if affix_to is None or affix_to.get("jid").split("/")[0] != recipient:
        raise ValueError("wrong to affix")
    return root.find(f"{{{SCE}}}content/{{jabber:client}}body").text


async def handle(request):
    global SESSION
    cmd = request["cmd"]
    if cmd == "init":
        Peer.own_jid = request["jid"]
        # One storage for everything, as Gajim has: the backends share the identity key.
        storage = MemoryStorage()
        SESSION = await Peer.create(
            [twomemo.Twomemo(storage), oldmemo.Oldmemo(storage)],
            storage,
            request["jid"],
            None,
            "undecided",
        )
        # Done catching up, as after Gajim's archive sync: empty messages go out at once.
        await SESSION.after_history_sync()
        own, _ = await SESSION.get_own_device_information()
        bundles = {ns: BUNDLES[(ns, request["jid"], own.device_id)] for ns in (OLD, NEW)}
        return {
            "device_id": own.device_id,
            "bundle": ET.tostring(bundles[OLD], encoding="unicode"),
            "bundle_v2": ET.tostring(bundles[NEW], encoding="unicode"),
        }
    if cmd == "peer":
        jid, device_id = request["jid"], request["device_id"]
        for namespace, key in ((OLD, "bundle"), (NEW, "bundle_v2")):
            BUNDLES[(namespace, jid, device_id)] = ET.fromstring(request[key])
            DEVICE_LISTS.setdefault((namespace, jid), {})[device_id] = None
            await SESSION.update_device_list(namespace, jid, DEVICE_LISTS[(namespace, jid)])
        return {}
    namespace = NAMESPACES[request["version"]]
    if cmd == "encrypt":
        text = request["text"]
        plaintext = envelope(text, Peer.own_jid, request["to"]) if namespace == NEW else text.encode()
        messages, errors = await SESSION.encrypt(
            frozenset([request["to"]]), {namespace: plaintext}, backend_priority_order=[namespace]
        )
        if errors:
            return {"error": repr(errors)}
        (message,) = messages.keys()
        return {"xml": ET.tostring(ETREE[namespace].serialize_message(message), encoding="unicode")}
    if cmd == "decrypt":
        SENT.clear()
        element = ET.fromstring(request["xml"])
        if namespace == NEW:
            message = twomemo.etree.parse_message(element, request["from"])
        else:
            message = await oldmemo.etree.parse_message(element, request["from"], Peer.own_jid, SESSION)
        plaintext, device, _ = await SESSION.decrypt(message)
        if plaintext is not None and namespace == NEW:
            text = open_envelope(plaintext, request["from"], Peer.own_jid)
        else:
            text = None if plaintext is None else plaintext.decode()
        return {"text": text, "device_id": device.device_id, "sent": list(SENT)}
    return {"error": f"unknown command {cmd}"}


async def main():
    loop = asyncio.get_running_loop()
    while True:
        line = await loop.run_in_executor(None, sys.stdin.readline)
        if not line:
            return
        try:
            reply = await handle(json.loads(line))
        except Exception as error:  # Report every failure to the test instead of dying.
            reply = {"error": f"{type(error).__name__}: {error}"}
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()


asyncio.run(main())
