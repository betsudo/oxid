# Dynamic PreProd issuers for local testing

Tracking: [#1266](https://github.com/betsudo/oxid/issues/1266). The missing
bilateral HTTPS issuer/DID linkage is security work tracked by
[#1273](https://github.com/betsudo/oxid/issues/1273).

## Scope

This test mode lets a protected PreProd wallet receive a Digital Passport from
another public HTTPS issuer. Offer review displays **Unverified endpoint** and
requires consent for each offer. Issuer-to-domain binding and saved approvals
are tracked in #1273.

- `oxid-adapter-openid4vci/development-dynamic-preprod-issuers` can prepare the
  existing Portal Digital Passport profile for another exact public HTTPS
  issuer, but only from an authenticated public PreProd Portal deployment
  factory whose caller explicitly enables the experiment.
- `oxid-adapter-vc-midnight/development-dynamic-preprod-issuers` verifies the
  returned Compact credential in the PreProd DID namespace without a
  configured issuer anchor. It still requires a valid detached proof, a fresh
  live resolution from the caller-supplied active-realm resolver, the exact DID
  subject/controller and assertion-method membership, and byte-exact equality
  between the resolved Ledger 9 Jubjub key and the proof signing key. A
  deactivated or non-live DID result fails.

The iOS simulator launcher enables both adapters with
`OXID_MOBILE_DYNAMIC_PREPROD_ISSUERS=1` alongside
`OXID_MOBILE_PORTAL_PROFILE=preprod` and `OXID_MOBILE_CUSTODY=native`.
Use an existing reviewed PreProd profile and its matching build inputs.
App builds reject this flag outside the PreProd debug profile.

## Public transport and consent boundary

Passive embedded-offer parsing makes no request and retains the existing exact
pre-authorized grant and `digital_passport_v1` checks. Active preparation:

1. accepts one canonical HTTPS issuer identifier, including an exact tenant
   path, and rejects URL credentials, query, fragment, IP literals, localhost,
   path aliases, and trailing-path aliases;
2. derives RFC 8615 well-known issuer and OAuth authorization-server URLs by
   inserting the well-known name before the tenant path;
3. admits at most 16 DNS answers, rejects the complete answer set if any
   address is loopback, private, link-local, shared, documentation, transition,
   multicast, or otherwise non-public, and pins the validated addresses into
   the no-proxy/no-redirect/no-retry native TLS client;
4. requires standardized Portal metadata, the exact offered issuer, and
   credential, nonce, and token endpoints on the same origin and inside the
   exact tenant path; and
5. stores no issuer approval. The existing protocol service still requires the
   ordinary `ACCEPT_CREDENTIAL_ISSUANCE` authority before token, nonce, holder
   DID proof, or credential requests. Endpoint constraints are rechecked before
   each secret-bearing request.

The existing Portal response decoder checks the signed Compact body's holder
address and method against the exact holder-binding method selected in the
accepted issuance request before the credential can reach persistence.

## Wallet integration

The protected PreProd composition selects its resolver from the signed
deployment after chain authentication. With the opt-in flag it supplies that
resolver to the Compact credential verifier used by encrypted persistence.
The ordinary configured issuer anchor is used outside the test mode.

The flow supports the embedded pre-authorized code offer and Portal Digital
Passport wire format. Token, nonce, and credential endpoints must stay within
the issuer's HTTPS origin and tenant. External authorization servers, other
formats, and deferred issuance require separate support.

Live qualification needs a fresh test offer and an initialized protected
PreProd wallet with an active published DID. Verify that the credential appears
in Documents, reopen the wallet, and reverify the issued credential. #1273
tracks restoration of bilateral issuer linkage before release use.
