# ADR-0125: Admit and remember verified Midnight credential issuers

- Status: Proposed
- Date: 2026-12-07
- Tracking: [#1266](https://github.com/betsudo/oxid/issues/1266)
- Related: [ADR-0089](0089-compose-identity-consent-as-four-question-ceremonies.md), [ADR-0118](0118-centralize-native-transport-trust.md), [ADR-0124](0124-separate-public-midnight-routes-from-transport-authentication.md)

## Context

A funded PreProd wallet can hold a valid Midnight DID while its app build admits
only one HTTPS issuer. A second deployment on the same chain therefore needs
another signed app profile. OpenID4VCI identifies an issuer by HTTPS. The
credential can identify its signer by DID. Oxid needs independently verifiable
evidence that ties those identifiers together on the wallet's active chain.
See [OpenID4VCI 1.0 §14.4](https://openid.net/specs/openid-4-verifiable-credential-issuance-1_0.html#name-relationship-between-the-cr).

## Proposed decision

Support two sources of issuer admission for the existing Midnight Digital
Passport profile.

- **Configured issuer.** A verified deployment policy binds the exact issuer
  identifier, realm and genesis, Midnight DID, authorized assertion method,
  and permitted endpoint origins. Preserve the existing standalone and Tailnet
  flows under their configured policies.
- **First-visit issuer.** After the user opens a review, retrieve bounded public
  metadata and binding evidence over HTTPS. Require the exact issuer identifier
  including any tenant path, the DID and genesis, and an authorized issuer
  assertion method. Validate the binding using a resolver trusted for the
  wallet's active realm. A verified domain-linkage statement is a candidate for
  self-service admission. The issuer integration must define the signed fields,
  validity, supported keys, and test fixtures before enabling this route.
  See [DIF Well Known DID Configuration](https://identity.foundation/.well-known/resources/did-configuration/).

The application supplies the trust result to Dioxus. It describes the verified
issuer binding or reports why verification could not complete. A URL rendered
from the offer and a successful TLS connection alone supply no DID trust result.

| Review state | Holder experience |
| --- | --- |
| Standalone flow without a trust result | Show **Unverified endpoint** as required by ADR-0089. |
| Verified issuer visiting this wallet for the first time | Show the issuer URL, credential type, and receiving wallet network in one review. Offer **Receive once**, **Receive and remember**, and **Decline**. |
| Configured or remembered issuer with a current verified binding | Show the ordinary credential review. Require consent for this offer. |
| Missing binding, wrong realm, expired policy, or unsupported flow | Explain the relevant failure and leave redemption unavailable. |

Store a remembered choice by wallet profile, network and genesis, full issuer
identifier, and issuer DID. A Settings action lets the holder forget it. Refresh
the verified binding and authorized assertion method on every use. Accept key
rotation only when current DID and binding evidence authorize the new method.
A materially different issuer identity requires first-visit approval again.

Bind each prepared session to the selected wallet, verified issuer, permitted
credential configuration, and trust-policy version. Recheck these before
exchanging the code. Verify the returned credential against the same issuer
DID, authorized assertion method, and holder binding before saving it.

## Network and privacy boundaries

Passive scan or link intake makes no requests to unlisted issuers. Active review
may read only the public documents needed for validation. Apply the native
transport policy, deny private and loopback addresses on public discovery, and
validate the resolved connection address against redirects and DNS rebinding.
Authorized standalone or Tailnet routes keep their explicit transport policy.
The offer code, holder DID, and proof stay private until verification and consent.
Remembered approval applies only to credential issuance and grants no access to
presentation, wallet signing, or later redemption without consent.

## Rollout

Implement the application trust result and proof of issuer binding before
replacing the standalone cue. This ADR proposes to supersede only the
OpenID4VCI issuer display rule in ADR-0089 once the new result is available.
Presentation, SIOPv2, and existing exact-consent rules retain their current
policy.

Qualify two issuers on one realm with a single build. Cover first-visit
approval, restart, forgetting, profile switches, key rotation, wrong genesis,
substituted signing key, and a declined offer. Record zero HTTP calls on
passive intake and zero secret exchanges on failed verification or refusal.
Prove the headless flow first, then the iOS simulator. Use a fresh hosted
PreProd offer after the deployment can prove its issuer binding.
