"""An OMEMO 0.3 peer built on python-omemo and oldmemo, the stack Gajim uses.

Driven by tests/interop.rs over stdin/stdout, one JSON object per line. PEP is
simulated in memory: the test hands over the Rust device's bundle and device list,
and reads this peer's back.

Requests and replies:
  {"cmd": "init", "jid": J}                    -> {"device_id", "bundle"}
  {"cmd": "peer", "jid", "device_id", "bundle"} -> {}
  {"cmd": "encrypt", "to": J, "text": T}       -> {"xml"}
  {"cmd": "decrypt", "from": J, "xml": X}      -> {"text", "device_id", "identity_key", "sent"}

"sent" lists the elements python-omemo sent on its own (for example the empty
message that completes a session), so the test can deliver them back.
Errors come back as {"error": "..."}.
"""

import asyncio
import json
import sys
import xml.etree.ElementTree as ET

import oldmemo
import oldmemo.etree
import omemo
from omemo.storage import Just, Nothing, Storage
from omemo.types import TrustLevel

NAMESPACE = oldmemo.oldmemo.NAMESPACE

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
        BUNDLES[(bundle.bare_jid, bundle.device_id)] = oldmemo.etree.serialize_bundle(bundle)

    @staticmethod
    async def _download_bundle(namespace, bare_jid, device_id):
        element = BUNDLES.get((bare_jid, device_id))
        if element is None:
            raise omemo.BundleNotFound(f"no bundle for {bare_jid}/{device_id}")
        return oldmemo.etree.parse_bundle(element, bare_jid, device_id)

    @staticmethod
    async def _delete_bundle(namespace, device_id):
        BUNDLES.pop((Peer.own_jid, device_id), None)

    @staticmethod
    async def _upload_device_list(namespace, device_list):
        DEVICE_LISTS[Peer.own_jid] = dict(device_list)

    @staticmethod
    async def _download_device_list(namespace, bare_jid):
        return dict(DEVICE_LISTS.get(bare_jid, {}))

    async def _evaluate_custom_trust_level(self, device):
        return TrustLevel.TRUSTED if device.trust_level_name == "trusted" else TrustLevel.UNDECIDED

    async def _make_trust_decision(self, undecided, identifier):
        for device in undecided:
            await self.set_trust(device.bare_jid, device.identity_key, "trusted")

    @staticmethod
    async def _send_message(message, bare_jid):
        SENT.append(ET.tostring(oldmemo.etree.serialize_message(message), encoding="unicode"))


SESSION = None


async def handle(request):
    global SESSION
    cmd = request["cmd"]
    if cmd == "init":
        Peer.own_jid = request["jid"]
        SESSION = await Peer.create(
            [oldmemo.Oldmemo(MemoryStorage())],
            MemoryStorage(),
            request["jid"],
            None,
            "undecided",
        )
        own, _ = await SESSION.get_own_device_information()
        bundle = BUNDLES[(request["jid"], own.device_id)]
        return {"device_id": own.device_id, "bundle": ET.tostring(bundle, encoding="unicode")}
    if cmd == "peer":
        jid, device_id = request["jid"], request["device_id"]
        BUNDLES[(jid, device_id)] = ET.fromstring(request["bundle"])
        DEVICE_LISTS.setdefault(jid, {})[device_id] = None
        await SESSION.update_device_list(NAMESPACE, jid, DEVICE_LISTS[jid])
        return {}
    if cmd == "encrypt":
        messages, errors = await SESSION.encrypt(
            frozenset([request["to"]]), {NAMESPACE: request["text"].encode()}
        )
        if errors:
            return {"error": repr(errors)}
        (message,) = messages.keys()
        return {"xml": ET.tostring(oldmemo.etree.serialize_message(message), encoding="unicode")}
    if cmd == "decrypt":
        SENT.clear()
        message = await oldmemo.etree.parse_message(
            ET.fromstring(request["xml"]), request["from"], Peer.own_jid, SESSION
        )
        plaintext, device, _ = await SESSION.decrypt(message)
        bundle = BUNDLES[(request["from"], device.device_id)]
        identity = bundle.find(f"{{{NAMESPACE}}}identityKey").text
        return {
            "text": None if plaintext is None else plaintext.decode(),
            "device_id": device.device_id,
            "identity_key": identity,
            "sent": list(SENT),
        }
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
