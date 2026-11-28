"""Makes the OMEMO 2 test vectors in this folder with python-twomemo, the implementation
Gajim uses (pip install 'twomemo==2.1.0').

The randomness python-twomemo draws is replaced by fixed values, so the Rust code given
the same values must produce the same bytes. Run from anywhere:

    python3 -I make_vectors.py

It rewrites payload.rs and session.rs next to it.
"""

import asyncio
import os
from unittest import mock

import doubleratchet.recommended.diffie_hellman_ratchet_curve25519 as dh_ratchet
import twomemo.twomemo as tm
import x3dh
import x3dh.base_state
import x3dh.identity_key_pair
import xeddsa

HERE = os.path.dirname(os.path.abspath(__file__))


def fixed(start, length=32):
    return bytes((start + i) % 256 for i in range(length))


def clamp(key):
    key = bytearray(key)
    key[0] &= 248
    key[31] &= 127
    key[31] |= 64
    return bytes(key)


def rust(name, value):
    if isinstance(value, bytes):
        return f'pub const {name}: &str = "{value.hex()}";\n'
    return f"pub const {name}: u32 = {value};\n"


def write(file, consts):
    with open(os.path.join(HERE, file), "w") as out:
        out.write("// Made by make_vectors.py with python-twomemo 2.1.0. Do not edit.\n\n")
        for name, value in consts:
            out.write(rust(name, value))


async def payload():
    plaintext = b"<envelope xmlns='urn:xmpp:sce:1'><content><body xmlns='jabber:client'>Hi</body></content><rpad>7He2GE</rpad></envelope>"
    with mock.patch.object(tm.secrets, "token_bytes", lambda n: fixed(0, n)):
        content, key_material = await tm.Twomemo.encrypt_plaintext(None, plaintext)
    write(
        "payload.rs",
        [
            ("PAYLOAD_PLAINTEXT_HEX", plaintext),
            ("PAYLOAD_CIPHERTEXT", content.ciphertext),
            ("PAYLOAD_TAG", key_material.auth_tag),
        ],
    )


async def session():
    alice_priv = clamp(fixed(0x10))
    bob_priv = clamp(fixed(0x30))
    spk_priv = clamp(fixed(0x50))
    pk_priv = clamp(fixed(0x70))
    ek_priv = clamp(fixed(0x90))
    alice_ratchet = clamp(fixed(0xB0))
    bob_ratchet = clamp(fixed(0xD0))
    key_material = fixed(0xF0, 48)
    second_material = fixed(0x01, 48)
    reply_material = fixed(0x02, 48)
    spk_id, pk_id = 3, 7

    spk_pub = xeddsa.priv_to_curve25519_pub(spk_priv)
    pk_pub = xeddsa.priv_to_curve25519_pub(pk_priv)
    bob_ik = xeddsa.priv_to_ed25519_pub(bob_priv)
    bundle = x3dh.Bundle(
        identity_key=bob_ik,
        signed_pre_key=spk_pub,
        signed_pre_key_sig=xeddsa.ed25519_priv_sign(bob_priv, spk_pub),
        pre_keys=frozenset([pk_pub]),
    )

    alice = tm.StateImpl.create(
        x3dh.IdentityKeyFormat.ED_25519,
        x3dh.HashFunction.SHA_256,
        tm.StateImpl.INFO,
        x3dh.identity_key_pair.IdentityKeyPairPriv(alice_priv),
    )
    with mock.patch.object(x3dh.base_state.secrets, "token_bytes", lambda n: ek_priv):
        shared_secret, associated_data, header = await alice.get_shared_secret_active(bundle)

    args = (
        dh_ratchet.DiffieHellmanRatchet,
        tm.RootChainKDFImpl,
        tm.MessageChainKDFImpl,
        tm.DoubleRatchetImpl.MESSAGE_CHAIN_CONSTANT,
        1000,
        1000,
        tm.AEADImpl,
    )
    with mock.patch.object(dh_ratchet.DiffieHellmanRatchet, "_generate_priv", staticmethod(lambda: alice_ratchet)):
        alice_ratchet_state, first = await tm.DoubleRatchetImpl.encrypt_initial_message(
            *args, shared_secret, spk_pub, key_material, associated_data
        )
    kex = tm.KeyExchangeImpl(header, spk_id, pk_id).serialize(first.ciphertext)
    second = await alice_ratchet_state.encrypt_message(second_material, associated_data)

    # Bob takes the exchange as python-twomemo does, and answers.
    bob = tm.StateImpl.create(
        x3dh.IdentityKeyFormat.ED_25519,
        x3dh.HashFunction.SHA_256,
        tm.StateImpl.INFO,
        x3dh.identity_key_pair.IdentityKeyPairPriv(bob_priv),
    )
    passive_header = x3dh.Header(header.identity_key, header.ephemeral_key, spk_pub, pk_pub)
    with mock.patch.object(bob, "_BaseState__signed_pre_key", x3dh.signed_pre_key_pair.SignedPreKeyPair(spk_priv, b"", 0)), \
         mock.patch.object(bob, "_BaseState__pre_keys", {x3dh.pre_key_pair.PreKeyPair(pk_priv)}):
        bob_secret, bob_ad, _ = await bob.get_shared_secret_passive(passive_header)
    assert bob_secret == shared_secret and bob_ad == associated_data
    with mock.patch.object(dh_ratchet.DiffieHellmanRatchet, "_generate_priv", staticmethod(lambda: bob_ratchet)):
        bob_ratchet_state, decrypted = await tm.DoubleRatchetImpl.decrypt_initial_message(
            *args, shared_secret, spk_priv, first, associated_data
        )
    assert decrypted == key_material
    reply = await bob_ratchet_state.encrypt_message(reply_material, associated_data)

    write(
        "session.rs",
        [
            ("ALICE_IDENTITY_PRIVATE", alice_priv),
            ("ALICE_IDENTITY_ED25519", xeddsa.priv_to_ed25519_pub(alice_priv)),
            ("BOB_IDENTITY_PRIVATE", bob_priv),
            ("BOB_IDENTITY_ED25519", bob_ik),
            ("BOB_SIGNED_PREKEY_PRIVATE", spk_priv),
            ("BOB_SIGNED_PREKEY", spk_pub),
            ("BOB_SIGNED_PREKEY_SIGNATURE", bundle.signed_pre_key_sig),
            ("BOB_SIGNED_PREKEY_ID", spk_id),
            ("BOB_PREKEY_PRIVATE", pk_priv),
            ("BOB_PREKEY", pk_pub),
            ("BOB_PREKEY_ID", pk_id),
            ("ALICE_EPHEMERAL_PRIVATE", ek_priv),
            ("ALICE_EPHEMERAL", header.ephemeral_key),
            ("ALICE_RATCHET_PRIVATE", alice_ratchet),
            ("SHARED_SECRET", shared_secret),
            ("ASSOCIATED_DATA", associated_data),
            ("KEY_MATERIAL", key_material),
            ("KEY_EXCHANGE", kex),
            ("SECOND_KEY_MATERIAL", second_material),
            ("SECOND_MESSAGE", second.ciphertext),
            ("REPLY_KEY_MATERIAL", reply_material),
            ("REPLY_MESSAGE", reply.ciphertext),
        ],
    )


asyncio.run(payload())
asyncio.run(session())
