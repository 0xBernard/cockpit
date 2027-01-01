# Cockpit — Google AI Plan Integration Plan (a.k.a. "Antigravity" / Gemini path)

- **Status:** Proposal — not ratified, no code written. The project owner registers the OAuth client first; implementation starts only after this doc is ratified.
- **Date:** 2026-11-28
- **Audience:** Project owner (decisions), Codex CLI (implementation, later)
- **Supersedes/details:** `001-architecture.md` §8 "Gemini Path" and Phase 5 of §10. That section assumed the only routes were `agy` today and an unannounced Google opening "~Dec 2". The opening has now effectively happened in public: `earendil-works/pi` PR #12614 ("Google AI plan", draft, opened 2026-11-27) implements exactly the third-party harness route we were waiting for.
- **Source of truth for wire details:** the PR diff at commit `628d2cc` (`https://github.com/earendil-works/pi/pull/12614`, 29 files, +1710/−4, **draft, unmerged** as of 2026-11-28). Line references below point at that diff.

---

## 1. What the pi PR actually does

pi added a new provider, `google-ai-plan`, that lets the pi coding agent use the **Google AI plan quota** (Ultra; likely Pro-tier too, see §7) instead of a paid API key. Key facts, all from the diff:

- **Endpoint:** `POST https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota` with `Authorization: Bearer <access token>`. This is the Interactions API's per-user-quota variant — the plan-quota twin of the normal Interactions endpoint.
- **Stateless only:** every request sends `store: false` and the full conversation as typed steps (`user_input`, `thought`, `model_output`, `function_call`, `function_result`). Response is an SSE stream (`step.start` / `step.delta` / `step.stop`, closed by `interaction.completed`).
- **Auth:** Google OAuth **Desktop app** client + loopback redirect (`http://127.0.0.1:<ephemeral>/oauth2callback`) + PKCE (S256) + OIDC nonce + **DPoP (RFC 9449)** on token-endpoint calls. The refresh token is DPoP-bound to a P-256 key generated on the machine; the key is stored alongside the credential. Model calls use the access token as a plain Bearer — DPoP is only for the token endpoint.
- **Scope:** `openid email profile https://www.googleapis.com/auth/generative-language.peruserquota`.
- **Client approval is per-app:** "Google approves each app's client separately and does not allow one app to use another's, so pi-ai ships none." pi's own client (`1023131902207-qip7ip8p3hl0hi4cptjkv2dkigkt03om.apps.googleusercontent.com`) is approved for pi only. Forks/other apps must register their own (see the PR's `client-identity.ts` and `packages/ai/README.md` additions).
- **Google identifies apps by `User-Agent`** (`<app>/<version>`), so cockpit must send a stable one.
- **pi ships no client id in the library.** The coding-agent passes pi's own client into `googleAiPlanProvider({ clientId, clientSecret })`. Cockpit must do the same with the project owner's client.
- **Secret handling:** the desktop-app client secret is treated as non-confidential (RFC 8252 §8.5) — installed apps can't keep secrets. Loopback + PKCE + DPoP are what actually protect sign-in. Keep it out of git anyway (config/keychain, not tree).

### Fixed model catalog (no list endpoint)
The plan has no model-list endpoint; the catalog is hardcoded from Google's partner docs:

| Model ID | Name | Thinking levels |
|---|---|---|
| `gemini-4-hydrogen` | Gemini 4 Hydrogen | low–xhigh |
| `gemini-4-neon` | Gemini 4 Neon | low–xhigh |
| `gemini-4-carbon` | Gemini 4 Carbon | low–high |
| `gemini-3.5-flash-lite` | Gemini 3.5 Flash-Lite | minimal–high |

All: `reasoning: true`, context 1,048,576, max output 65,536, input text+image, input limit 100 MB (interactions API) / 3,600 images, cost 0 (plan-covered). Hydrogen/Neon/Carbon tier availability per plan is uncertain (see §7).

### Error taxonomy (from `google-interactions-errors.ts`)
- **429 per-minute** → retryable.
- **429 daily limit** ("reached today's … limit", `QuotaFailure` per-day, or `limit: 0`) → **not** retried. `limit: 0` means "model not on your plan".
- **402/403** → no eligible plan ("Upgrade at one.google.com/ai").
- **401 / 403 with `ACCESS_TOKEN_SCOPE_INSUFFICIENT`** → re-authenticate.
- **403 `SERVICE_DISABLED` / "oauth client is not authorized"** → Google killed the client (kill switch). Not user-fixable; surface as "plan temporarily unavailable".
- **400 "not supported for per-user quota"** → model not on plan.
- Non-2xx bodies come in three shapes: flat JSON object, JSON array of `google.rpc.Status`, or SSE `event: error`.

### Token lifecycle details worth copying verbatim
- Code exchange: DPoP proof with `jti = base64url(sha256(code))` — a random jti fails and burns the single-use code.
- ID token checked for `iss` (`accounts.google.com`), `aud == client_id`, `exp`, `nonce`.
- Refresh: DPoP proof with random `jti`; on `use_dpop_nonce` retry once with the server's `DPoP-Nonce`; on `invalid_dpop_proof` retry once with `iat` taken from the response `Date` header (clock-skew). Keep the newest nonce for next time. `invalid_grant` / `unauthorized_client` are final → force re-login.
- Refresh ~5 min before expiry; Google's docs ask for that.
- DPoP signatures are raw R‖S (64-byte), not DER — WebCrypto's default ECDSA output is already correct; a DER-emitting path will fail.

### Refresh-token caveat
Google's docs (as cited in the PR) treat the refresh grant as expiring (~7 days) or revocable. The PR maps `invalid_grant` → "sign in again". Cockpit should expect occasional forced re-sign-in and make that a clean UX path, not an error state.

---

## 2. What the project owner has to do (the gating step)

1. **Have an eligible Google AI plan.** Ultra is what the PR targets; it is unclear whether Pro gets the same per-user quota endpoint (see §7). Confirm the plan at https://one.google.com/ai.
2. **Create a Google Cloud project** (or reuse one) and an **OAuth consent screen** (External; app name e.g. "Cockpit", support email, no sensitive scopes beyond the two below).
3. **Create an OAuth client ID of type `Desktop app`.** Note the client ID and secret.
4. **Request Google approval for the AI-plan / per-user-quota scope** (`generative-language.peruserquota`) for that client. This is the step with no public self-serve path: pi's client was approved by Google individually, and an unapproved client reportedly gets `Error 401: disabled_client` at consent time (qiuhuiming on the PR). Expect to go through Google's AI plan / partner program or a Google contact; the PR itself cites non-public "partner docs" (model list, error taxonomy). **Treat approval as the long pole and start it now.**
5. Hand the client id/secret to cockpit config (not git). Cockpit stores them in `~/.config/cockpit/config.toml` (non-secret id) + OS keychain or env for the secret, per 001 §3 (secrets never in SQLite, never in the repo).

Nothing in cockpit can be end-to-end tested until step 4 lands. Everything else can be built and tested against a mock.

---

## 3. How cockpit incorporates it

Design intent: **this is the `GeminiDirectAdapter` that 001 §8 and Phase 5 already reserved** — now concrete instead of hypothetical. It is the plan for "how we use Antigravity/Gemini" going forward; `agy` remains the working path until this lands and is proven.

### 3.1 Naming / provider slot
Keep the logical provider `gemini` in `config.toml` with `transport` selecting the backend, exactly as §8 specifies:

```toml
[providers.gemini]
transport = "google_ai_plan"        # later: becomes the default once proven; "agy_cli" stays as fallback
client_id = "…apps.googleusercontent.com"
client_secret_ref = "keychain:cockpit/google-ai-plan"   # or env GOOGLE_AI_PLAN_CLIENT_SECRET
user_agent = "Cockpit/<version>"
```

`session_bindings.transport_kind` already exists in the schema for exactly this swap — switching transport keeps sessions readable and triggers the §3 handoff-seed path instead of losing history.

### 3.2 New adapter: `GoogleAiPlanAdapter` (Rust, cockpit-core)
Implements the existing `Backend` trait. Sketch of the work, mapped from the PR:

- **OAuth module** (`auth/google_ai_plan.rs`): loopback callback server on `127.0.0.1:0` with `/oauth2callback`; PKCE S256; state + nonce; ID-token validation (`iss`/`aud`/`exp`/`nonce`); DPoP keypair generation (P-256, JWK stored in keychain next to refresh token); token exchange and refresh with the exact retry matrix in §1 (`use_dpop_nonce` → retry with server nonce; `invalid_dpop_proof` → retry with `Date`-header `iat`; `invalid_grant`/`unauthorized_client` → re-auth). Proactive refresh ~5 min before expiry behind a credential-store lock (single refresh across concurrent turns).
- **Wire client** (`api/google_interactions.rs`): SSE POST to `…/v1beta/interactions:createPerUserQuota`; request builder producing `{model, store:false, stream:true, system_instruction?, tools?, generation_config?, input: Step[]}` from cockpit's `TurnRequest` + transcript; step (de)serialization for `user_input` / `model_output` / `thought` / `function_call` / `function_result`; signed-thought replay (a thought step carries a signature that must be replayed on the next turn; calls without one get `skip_thought_signature_validator`); thinking levels mapped per model; `tool_choice` passthrough; strict JSON-Schema tool params.
- **Error classification** (`api/google_interactions_errors.rs`): port the PR's classifier verbatim — per-minute 429 retryable; daily-limit and not-on-plan 429 final; 402/403 upgrade hint; `SERVICE_DISABLED` → "plan unavailable" kill-switch message; SSE `event: error` frames; three body shapes (object / array of `google.rpc.Status` / SSE error). Wire into cockpit's existing retry policy so plan errors are never silently retried.
- **Streaming → `TurnEvent`**: `step.start/delta/stop` → `TextDelta` / `ReasoningDelta` (thought steps) / `ToolCallStart`/`ToolCallResult` (function_call/function_result) / `TurnComplete` + `UsageReport` from the terminal `interaction.completed` usage block. `usage_source = exact` when Google reports tokens; cost stays 0 (plan-covered) — do not invent prices.
- **Model catalog**: static table (no list endpoint), exposed via `list_models()`; unavailable-model errors already handled by the classifier.
- **Statelessness & caching:** every turn resends the full transcript as steps — same "append-only tail" discipline as the HTTP adapters in 001 §3/§4. Tier-1 seed must stay byte-stable; the context assembler does not change.
- **UI/config:** provider shows in the switcher once `client_id` is set; "Sign in with Google (AI plan)" button runs the loopback flow in the system browser; credential lives in keychain; `Providers & Health` screen gains a `health_check` that does a 1-token Interactions call and reports plan/eligibility errors distinctly (401 → re-login; 403 SERVICE_DISABLED → kill switch; 402/403 → upgrade hint).

### 3.3 What stays the same
- `AgyCliAdapter` stays the default until the plan adapter is proven end-to-end. `agy` and the plan route can coexist (different `transport_kind`).
- 001's `OpenAiCompatHttpAdapter`, memory tiers, subagent broker, usage ledger: unchanged. Subagent broker works identically over either Gemini transport.
- No changes to `Cargo.toml` deps beyond what's needed (WebCrypto→ Rust crypto: `p256`, `sha2`/`base64ct` or `jsonwebtoken`-style ES256 with raw R‖S output — verify signature format, Google rejects DER).

### 3.4 What we are NOT doing
- Not using pi's OAuth client (Google approves per-app; pi's is pi-only).
- Not forking pi to "borrow" it — the point is a first-class Rust adapter in cockpit.
- No fallback to scraping Antigravity session tokens or private endpoints beyond this documented route.
- No code until this doc is ratified and step 4 of §2 is at least in motion.

---

## 4. Suggested sequencing

1. Project owner: plan confirmed + Cloud project + Desktop client created; approval request submitted (§2). **Blocking for everything below except 2–3.**
2. Codex: mock-server fixture of the Interactions SSE stream + OAuth loopback harness (fixtures captured from the pi PR's behavior, or handwritten from §1). Implement adapter + tests behind a feature flag. (~Phase 5 scope, can be pulled forward in parallel with Phases 1–4 since it doesn't touch them.)
3. When client approved: flip `transport = "google_ai_plan"`, run the §8-style acceptance test (multi-turn, tool call, resume after restart, usage rows, error paths: 429 daily, 403 SERVICE_DISABLED, 401 re-login).
4. Update `001-architecture.md` §8 to "done" and renumber Phase 5 accordingly.

## 5. Risks / open questions

1. **Approval is opaque and per-app.** No public form; the PR cites unpublished partner docs. If Google never approves a personal/third-party client, the whole route is dead and agy stays the answer. Mitigation: none technical — start the request early; the project owner to find the right Google channel (AI plan partner program / his Google contact).
2. **Plan tier vs model availability.** PR labels everything "Ultra"; PR discussion notes Hydrogen (all plans), Neon (Pro+), Carbon (Ultra-only), Flash-Lite (all plans) per Google's plan docs, and the 429 `limit: 0` classifier handles "not on plan". Exact entitlement per tier is unverified — treat as unknown until first live call.
3. **The PR is a draft.** Endpoint shapes, scope, or model list could change before merge; the doc above describes commit `628d2cc`. Pin the fixtures to that commit and re-diff before implementing.
4. **"Dec 2" date was never confirmed** and may have passed silently or slipped; nothing here depends on the date, only on approval of the client.
5. **ToS/kill-switch risk.** Google can disable the client (`SERVICE_DISABLED`). Cockpit must degrade to `agy` cleanly (config flip), not hard-fail.
6. **DPoP + token refresh complexity** — the fiddliest part; the pi implementation (~320 lines, well-commented) is the reference. Codex should port it nearly verbatim, not reinvent.
7. **Antigravity naming:** `agy` (Google's own harness) and this per-user-quota route are different surfaces backed by the same plan quota. This doc covers the sanctioned third-party route; `agy` remains the fallback and the subagent/swarm reference.
8. **Hermes Agent** (`NousResearch/hermes-agent#159701`) and nanocode are landing the same Interactions-API route — useful cross-checks for fixtures and for spotting spec drift.

## 6. References

- pi PR #12614 (draft): https://github.com/earendil-works/pi/pull/12614 — commits `ba012df`…`628d2cc`
- Key files in the PR: `packages/ai/src/auth/oauth/google-ai-plan.ts` (OAuth+DPoP), `packages/ai/src/api/google-interactions.ts` (+`.lazy.ts`, `google-interactions-errors.ts`), `packages/ai/catalog/providers/google-ai-plan.ts` (model catalog), `packages/coding-agent/src/core/client-identity.ts` (pi's own client; forks must register their own), `packages/ai/README.md` ("OAuth Providers" section)
- Sibling implementations: `NousResearch/hermes-agent#159701`; nanocode "google-ai-plan" harness
- Existing cockpit context: `docs/design/001-architecture.md` §2 (Backend trait), §3 (sessions/swap), §8 (Gemini path), Phase 5; `docs/research/agy-swarm.md` (agy capability baseline)
- Plans page: https://one.google.com/ai

## 7. Open questions for the project owner

1. Which Google AI plan are you on (Pro vs Ultra)? Determines which of the four models we should expect to work.
2. Do you already have a route to request the per-user-quota approval (Google contact / partner program), or should we probe the Cloud Console for a self-serve path?
3. If approval is refused: fall back to `agy` indefinitely, or pursue pi/Hermes as the daily driver instead of cockpit for Gemini?
4. Sign-off on scope: doc-only for now, or green-light Phase-2 items (fixtures + adapter behind a flag) in parallel with the approval wait?

---

## 8. Approval process — what the evidence shows (2026-11-28)

No public application process exists yet; everything below is inference from public artifacts. Treat as provisional until the expected ~2026-12-02 announcement.

- **Pi was approved privately.** X thread (@ohayou792, 2026-11-27) and Pi's README state Google approved Pi's own OAuth client; Google has published nothing confirming it. Pi submitted an OAuth access request and Google approved it — per-app, not per-developer.
- **Hermes/Nous got the same treatment earlier and quietly.** Solstice (Hermes's Google plan provider) launched hidden ~Oct 6 2026; its sign-in is brokered by Nous Portal (secret held server-side) and was restricted to approved testers — issue NousResearch/hermes-agent#160151 (2026-11-25): non-testers hit `403 access_denied` ("app has not completed the Google verification process… developer-approved testers only").
- **Unapproved Pi forks/clients are dead on arrival.** `401 disabled_client` before consent (qiuhuiming, PR #12614, 2026-11-28). Google disables clients not approved for the scope.
- **The scope exists in Cloud Console** (`generative-language.peruserquota`, listed under Gemini API: "Use your Google Account to access generative AI capabilities in this app"), but listing ≠ eligibility; the Oct 2026 developer-forum answer from Google staff said there were "no announced plans" for third-party consumer-plan access. The Dec 2 drop is expected to change that.
- **Pattern across both approved apps:** Google approves *applications* (Pi, Hermes), not individuals; approval is per-client, revocable per-client (kill switch), and (for Hermes at least) gated to a tester list until verification completes.
- **Google's current official line** (discuss.ai.google.dev, Oct 2026): consumer plan quota in third-party harnesses is not a supported self-serve flow; supported paths are AI Studio API key or Gemini Enterprise.

**Implications for cockpit:** a personal/tool client with no org behind it is unlikely to be approved today. Realistic paths after Dec 2: (a) official self-serve/partner program announced; (b) ride Hermes/Nous Portal's approved path from cockpit (the project owner is changing Hermes on/around Dec 2 anyway); (c) keep `agy` as the Gemini route. Registering our own client now is still useful as a probe (add the project owner as test user, attempt consent; success/failure is information) but expect `access_denied`/`disabled_client` until Google opens the program.

---

## 9. Addendum — Antigravity ACP is the sanctioned Gemini path (2026-12-01)

The project owner called the ACP route the clean path and the Google AI Plan / per-user-quota route (§1–§8) is no longer the intended way in for cockpit.

- **ToS basis.** Google Antigravity Additional Terms of Service (https://antigravity.google/terms/, §6): "running the unmodified Antigravity harness through its supported interfaces—such as wrapping it with a third-party UI (e.g., via agent client protocol), calling it as a tool or subagent from another harness, using the Antigravity CLI in headless mode … is permitted." What remains prohibited: lifting Antigravity OAuth tokens into third-party software, repurposing the harness as a raw model proxy, or sharing/pooling entitlements. Cockpit's `agy_acp` transport wraps the unmodified `agy` binary over `agy acp`, so it sits squarely in the permitted lane. The CLI owns sign-in. Cockpit uses only the exit status of `agy login --status` to check it.
- **What changed in code (2026-12-01):** `gemini` provider (`agy_acp`, binary `agy`, effort `high`) flipped to `enabled = true` by default (`config.rs`, `config.example.toml`, UI seed); the "hold until Dec 2" gates removed. `~/.config/cockpit/config.toml` on the agent box enables it explicitly. ACP `initialize` handshake verified against agy 1.5.20 (returns protocolVersion 1, agentInfo "Antigravity ACP Server", authMethods incl. `oauth-personal`).
- **What did NOT change:** §1–§8 remain the reference for the per-user-quota route. It is unimplemented and stays optional/blocked on Google approval; if it ever ships it would be an additional transport, not a replacement, and would need its own review against these terms.
- **Usage/quota:** ACP turns ride the project owner's Antigravity entitlement; cockpit neither meters nor can enforce plan limits. Quota surfacing stays "not reported by agy" until Google exposes it.
- **Residual risks:** unauthenticated `agy` (no `agy` Google login on the machine) fails at turn time, not at health-check time — health currently proves the binary/ACP handshake, not Google auth. UI surfaces this as turn errors. A real end-to-end turn through the desktop app has not been run yet.
