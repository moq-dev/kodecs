# [S] Enforce minimum AES key size on kodecs-srt listener handshake

## Goal

Interpret `KeySettings.key_size` and `options::Encryption.key_size` on
`kodecs-srt` listeners as the minimum acceptable AES key size, accepting any
valid 16/24/32-byte key when `KeySize::Unspecified` and rejecting shorter keys
in `KeyingMaterialMessage` before PBKDF2 with `CoreRejectReason::Unsecure`.

Non-goals: adding a separate minimum-key-size field, changing caller key
generation (`KeySize::Unspecified` still generates AES-128 on callers), or
changing key-refresh behavior once a connection is established.

## Plan

Settled 2026-12-17 (maintainer, `/quest-import` on
[#359](https://github.com/moq-dev/kodecs/issues/359)): ✅ reuse
`KeySettings.key_size` / `options::Encryption.key_size` on listeners as the
minimum acceptable AES key size, rejecting shorter keys in
`KeyingMaterialMessage` before PBKDF2 with `CoreRejectReason::Unsecure`
(`1011`).

Important corrections and downstream impact:
- `libsrt` does **not** enforce a listener minimum key size itself (its
  responder adopts whatever key length the caller sends regardless of its own
  `SRTO_PBKEYLEN`), correcting the issue text.
- Behavioral semver break (`0.5 -> 0.6`, mark the implementation PR title with
  `!` so `release-plz` bumps minor): listeners that previously passed a
  non-`Unspecified` `KeySize` expecting it to be ignored will now reject
  callers with shorter keys. `KeySize::Unspecified` continues to accept any
  valid 16/24/32-byte key (preserving `moq-srt`'s default).
- Downstream (`moq-dev/moq`): `rs/moq-srt/src/server.rs` currently maps
  `CoreRejectReason::Unsecure` to `Refused::Unencrypted`, so downstream
  [moq-dev/moq#12395](https://github.com/moq-dev/moq/issues/12395) /
  [moq-dev/moq#12433](https://github.com/moq-dev/moq/pull/12433)
  (`listener-min-key-size.md`) must update that mapping when bumping
  `kodecs-srt` to `0.6`.

- **Enforce minimum key size before PBKDF2**:
  - In `kodecs-srt/src/protocol/encryption/stream.rs`:
    - Add a dedicated error variant (e.g. `KeyMaterialError::KeyTooShort`) to
      distinguish a key shorter than the listener's minimum from malformed key
      material or a wrong passphrase (`BadSecret`).
    - In `StreamEncryptionKeys::unwrap_from`, accept `min_key_size: KeySize`
      (or check right after `Self::check(key_material)?` and **before**
      `KeyEncryptionKey::new(passphrase, key_size, &salt)`): compare the
      validated key size from `KeyingMaterialMessage::key_len()` against the
      minimum (`key_size.as_raw() < min_key_size.as_raw()`).
    - Check the actual `KeyingMaterialMessage` via `StreamEncryptionKeys::check`,
      **never** the unauthenticated `HsV5Info.key_size` header field, so a
      caller cannot bypass the policy by advertising `AES256` in `HsV5Info`
      while sending a 16-byte `ext_km`.
    - Running the check before `KeyEncryptionKey::new` ensures weak keys
      neither waste PBKDF2 CPU nor misreport as `CoreRejectReason::BadSecret`
      when the passphrase also differs.
  - In `kodecs-srt/src/settings/encryption.rs`: pass `settings.key_size` through
    `CipherSettings::new` to `StreamEncryptionKeys::unwrap_from`.
  - In `kodecs-srt/src/protocol/pending_connection/hsv5.rs`: in
    `gen_access_control_response`, map `KeyMaterialError::KeyTooShort` to
    `ConnectionReject::Rejecting(CoreRejectReason::Unsecure.into())`, keeping
    `BadSecret` for wrong passphrase / unwrap failures.
- **Update docs, migration guide & comments**:
  - Add a `0.5 -> 0.6` entry in `kodecs-srt/MIGRATE.md` noting that a
    non-`Unspecified` `key_size` on a listener now enforces a minimum accepted
    AES key size (rejecting shorter keys with `CoreRejectReason::Unsecure`),
    and that listeners wanting the previous behavior of accepting any valid key
    size should set `KeySize::Unspecified`.
  - Update `kodecs-srt/src/settings/encryption.rs` (`KeySettings` struct doc,
    `KeySettings.key_size`, `CipherSettings::new`),
    `kodecs-srt/src/options/encryption.rs` (`Encryption.key_size`, `KeySize`),
    `kodecs-srt/src/protocol/encryption/stream.rs`
    (`StreamEncryptionKeys::unwrap_from`),
    `kodecs-srt/src/protocol/pending_connection/hsv5.rs`, and
    `kodecs-srt/src/packet/control/mod.rs` (`CoreRejectReason::Unsecure`
    `Display` text, which currently prints only `"password required or unexpected"`)
    to reflect listener minimum key-size enforcement.
- **Update existing tests & add coverage**:
  - Update `kodecs-srt/src/protocol/pending_connection/listen.rs`
    (`accepts_the_callers_key_size`, which currently pairs an `AES128` caller
    with an `AES256` listener) and `kodecs-srt/src/tests/connect.rs`
    (`encrypted_connect`, which currently pairs an `AES192` caller with an
    `AES256` listener) to test `KeySize::Unspecified` (or a minimum `<=` the
    caller's size) for acceptance.
  - Add unit tests in `kodecs-srt/src/protocol/pending_connection/listen.rs`
    and `kodecs-srt/src/protocol/encryption/stream/test.rs`, plus simulator
    tests in `kodecs-srt/src/tests/connect.rs`, covering:
    - `KeySize::Unspecified` accepting `AES128`, `AES192`, and `AES256`.
    - `AES128`/`AES192`/`AES256` minimums accepting callers at or above the
      minimum and rejecting shorter callers with `CoreRejectReason::Unsecure`.
    - Spoofed `HsV5Info.key_size = KeySize::AES256` paired with a 16-byte
      `ext_km` still rejected with `CoreRejectReason::Unsecure`.
    - Weak key paired with a **wrong** passphrase returning
      `CoreRejectReason::Unsecure` (proving the check runs before PBKDF2 /
      unwrap rather than reporting `BadSecret`).
  - Note: `kodecs-srt` is sans-io with no Cargo `libsrt` dev-dependency; live
    `srt-live-transmit` interop tests live in `kodecs-srt/tests/interop.rs`
    (`just interop`) as well as in `moq-dev/moq`. Add an ignored
    `#[ignore = "requires srt-live-transmit"]` case in
    `kodecs-srt/tests/interop.rs` verifying an `AES256`-minimum listener
    refuses an `srt-live-transmit` `pbkeylen=16` caller with
    `CoreRejectReason::Unsecure`, and run `just interop` if `srt-live-transmit`
    is available on the host (otherwise note the gap in the PR per `AGENTS.md`).
  - Run `nix develop --command just ci`.

## Closes

- [#359](https://github.com/moq-dev/kodecs/issues/359)
