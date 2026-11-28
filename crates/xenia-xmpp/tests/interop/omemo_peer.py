"""A Gajim-like XMPP client for tests/gajim.rs: slixmpp with slixmpp-omemo, which runs
python-omemo with the twomemo (OMEMO 2) and oldmemo (OMEMO 0.3) backends, publishing and
fetching devices and bundles over PEP on a real server.

slixmpp-omemo leaves OMEMO 2's SCE envelopes (XEP-0420) to the application, so this peer
wraps and checks them itself, as Gajim does.

    python3 -I omemo_peer.py JID PASSWORD HOST PORT CA_FILE

Prints one JSON object per line on stdout:
  {"event": "ready", "device_id": N}
  {"event": "message", "from": J, "version": "2" | "0.3", "text": T}
  {"event": "error", "error": "..."}
and reads commands, one per line, on stdin:
  {"cmd": "send", "to": J, "version": "2" | "0.3", "text": T}
"""

import asyncio
import json
import random
import ssl
import string
import sys
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape

import oldmemo
import oldmemo.etree
import omemo
import twomemo
import twomemo.etree
from omemo.storage import Just, Nothing, Storage
from slixmpp import ClientXMPP, JID
from slixmpp.plugins import register_plugin
from slixmpp_omemo import XEP_0384

NEW = twomemo.twomemo.NAMESPACE
OLD = oldmemo.oldmemo.NAMESPACE
SCE = "urn:xmpp:sce:1"


def emit(**event):
    sys.stdout.write(json.dumps(event) + "\n")
    sys.stdout.flush()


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


class Omemo(XEP_0384):
    default_config = {"fallback_message": "This message is OMEMO encrypted."}

    def plugin_init(self):
        self.__storage = MemoryStorage()
        super().plugin_init()

    @property
    def storage(self):
        return self.__storage

    @property
    def _btbv_enabled(self):
        return True

    async def _devices_blindly_trusted(self, blindly_trusted, identifier):
        pass

    async def _prompt_manual_trust(self, manually_trusted, identifier):
        session_manager = await self.get_session_manager()
        for device in manually_trusted:
            await session_manager.set_trust(device.bare_jid, device.identity_key, "BLINDLY_TRUSTED")


register_plugin(Omemo)


def envelope(text, sender, recipient):
    padding = "".join(random.choice(string.ascii_letters) for _ in range(random.randrange(0, 200)))
    return (
        f"<envelope xmlns='{SCE}'><content><body xmlns='jabber:client'>{escape(text)}</body></content>"
        f"<rpad>{padding}</rpad><to jid='{recipient}'/><from jid='{sender}'/></envelope>"
    ).encode()


def open_envelope(plaintext, sender, recipient):
    root = ET.fromstring(plaintext.decode())
    if root.tag != f"{{{SCE}}}envelope" or root.find(f"{{{SCE}}}rpad") is None:
        raise ValueError("not an OMEMO 2 envelope")
    affix_from, affix_to = root.find(f"{{{SCE}}}from"), root.find(f"{{{SCE}}}to")
    if affix_from is None or JID(affix_from.get("jid")).bare != sender:
        raise ValueError("wrong from affix")
    if affix_to is None or JID(affix_to.get("jid")).bare != recipient:
        raise ValueError("wrong to affix")
    body = root.find(f"{{{SCE}}}content/{{jabber:client}}body")
    return None if body is None else body.text


class Peer(ClientXMPP):
    def __init__(self, jid, password):
        super().__init__(jid, password)
        self.roster.auto_authorize = True
        self.roster.auto_subscribe = True
        for plugin in ("xep_0030", "xep_0060", "xep_0115", "xep_0163", "xep_0280", "xep_0334", "xep_0380"):
            self.register_plugin(plugin)
        self.register_plugin("xep_0384", module=sys.modules[__name__])
        self.add_event_handler("session_start", self.start)
        self.add_event_handler("omemo_initialized", self.initialized)
        self.add_event_handler("message", self.on_message)

    async def start(self, _event):
        self.send_presence()
        await self.get_roster()

    async def initialized(self, _event):
        session_manager = await self.plugin["xep_0384"].get_session_manager()
        own, _ = await session_manager.get_own_device_information()
        emit(event="ready", device_id=own.device_id)
        asyncio.create_task(self.commands())

    async def on_message(self, stanza):
        try:
            sender = stanza["from"].bare
            new = stanza.xml.find(f"{{{NEW}}}encrypted")
            old = stanza.xml.find(f"{{{OLD}}}encrypted")
            session_manager = await self.plugin["xep_0384"].get_session_manager()
            if new is not None and any(
                keys.get("jid") == self.boundjid.bare for keys in new.iter(f"{{{NEW}}}keys")
            ):
                message = twomemo.etree.parse_message(new, sender)
                plaintext, _, _ = await session_manager.decrypt(message)
                if plaintext is not None:
                    text = open_envelope(plaintext, sender, self.boundjid.bare)
                    emit(event="message", **{"from": sender, "version": "2", "text": text})
            elif old is not None:
                message = await oldmemo.etree.parse_message(old, sender, self.boundjid.bare, session_manager)
                plaintext, _, _ = await session_manager.decrypt(message)
                if plaintext is not None:
                    emit(event="message", **{"from": sender, "version": "0.3", "text": plaintext.decode()})
        except omemo.MessageNotForUs:
            pass
        except Exception as error:  # Report every failure to the test instead of dying.
            emit(event="error", error=f"{type(error).__name__}: {error}")

    async def send_encrypted(self, to, version, text):
        # Quark's PEP pushes don't reach this peer (slixmpp doesn't announce +notify the way
        # Quark reads it), so it reads the device lists itself, as Gajim does for unknown senders.
        await self.plugin["xep_0384"].refresh_device_lists({JID(to)}, force_download=True)
        session_manager = await self.plugin["xep_0384"].get_session_manager()
        namespace = NEW if version == "2" else OLD
        plaintext = envelope(text, self.boundjid.bare, to) if namespace == NEW else text.encode()
        messages, errors = await session_manager.encrypt(
            frozenset([to]), {namespace: plaintext}, backend_priority_order=[namespace]
        )
        if errors:
            raise RuntimeError(repr(errors))
        stanza = self.make_message(mto=JID(to), mtype="chat", mbody="This message is OMEMO encrypted.")
        for message in messages:
            etree = twomemo.etree if namespace == NEW else oldmemo.etree
            stanza.append(etree.serialize_message(message))
        stanza["eme"]["namespace"] = namespace
        stanza["eme"]["name"] = "OMEMO"
        stanza.enable("store")
        stanza.send()

    async def commands(self):
        loop = asyncio.get_running_loop()
        while True:
            line = await loop.run_in_executor(None, sys.stdin.readline)
            if not line:
                self.disconnect()
                return
            try:
                request = json.loads(line)
                if request["cmd"] == "send":
                    await self.send_encrypted(request["to"], request["version"], request["text"])
            except Exception as error:
                emit(event="error", error=f"{type(error).__name__}: {error}")


def main():
    jid, password, host, port, ca_file = sys.argv[1:6]
    peer = Peer(jid, password)
    peer.ca_certs = ca_file
    # The test CA is minimal; Python 3.13's strict X.509 checks want extensions it leaves out.
    peer.ssl_context.verify_flags &= ~ssl.VERIFY_X509_STRICT
    peer.connect(host=host, port=int(port))
    asyncio.get_event_loop().run_forever()


main()
