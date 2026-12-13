---
topic: networking
summary: "How two peers make contact, recover and report what they observed."
decisions: [3, 34, 65, 72, 78, 81, 82]
---

# Networking

A person can already [control a remote peer](gui.md#remote-control) over SSH. The app talks to that one peer. If the remote computer goes away, the laptop cannot query its store. Two local folders with the same network name do not change that.

**Planned.** Let the laptop’s own peer ask the home computer to [continue a crawl](crawling.md#let-the-laptop-sleep) and later [keep the signed evidence](storage.md#keeping-copies). The person should be able to move networks, get the copy and read it with the home computer off. A successful connection alone demonstrates none of that.

Use [Iroh for the exchanges](../decisions/082-iroh-transport.md). The integration below is **Proposed**. The [facts about home connections](../network/facts.md) explain why reopening yesterday’s path is not enough. [What to take from Iroh](../network/iroh.md) links the release sources and their limits.

## One endpoint per peer

Start the endpoint in the running peer, not the desktop app or each command. Supply the [peer key](peers.md#peer-key) to Iroh’s `Endpoint` builder. Keep the endpoint and its `Router` for the peer’s lifetime. Local work must not wait for a relay or an internet connection. On stop, stop accepting work, cancel outstanding exchanges and shut down the router.

1. Give `Endpoint::connect` the contact’s `EndpointAddr` and an application protocol name (ALPN). Iroh authenticates the endpoint ids and encrypts the connection, including when a relay carries it.
2. The receiving `Router` selects a `ProtocolHandler` by ALPN. Start with one versioned handler for OWC requests. Use [irpc or independent bidirectional streams](../network/iroh.md#choosing-tools-for-the-work) on the connection. If using an upstream protocol such as Blobs, register its own handler, not an OWC imitation. Wait for the authenticated handshake, not early data.
3. The handler reads `remote_id()` and a bounded request. Check the [scope and permission](#permission-to-do-work) before releasing data or doing work. Cap sizes before allocating, limit concurrent work and set deadlines. A malformed request must not stop the peer. A lost stream is not proof that a change was never applied.
4. Return a result or an explicit failure. A receiver must know when the result is complete. Retry reads where safe. Check a change by its signed id before repeating it.

The router chooses a protocol, **not a peer to do work**. Placement belongs to [storage](storage.md#keeping-copies), fetching to [crawling](crawling.md#sharing-a-crawl) and planning to [queries](queries.md#one-answer-from-many-peers). Add another ALPN only for a genuinely separate protocol. Never expose the local control socket, diary or process controls to this handler.

## Permission to do work

For the first exchange, give both computers the same fresh network id and each other’s expected peer id through a trusted channel. A local folder name is not a network id. Explicitly allow only the intended operations on the intended corpus, for example accepting a bounded crawl from this laptop and returning its captures to it. Bind each request to its origin, scope and unique id. A changed request cannot reuse an old acceptance. Deny everything else, including through any directly accessible companion handler. A contact, a topic or a content fingerprint is not permission.

This is a precondition for an experiment, not a second membership system or a rule that changes with network size. Keep the [resource check](peers.md#sharing-capacity) local. Before sharing between people, also establish the [member and authority](admin.md#checking-a-request) behind the peer. Recheck before releasing results, stop affected work when permission is withdrawn and do not revive it on an open connection. Never turn the absence of membership information into permission.

## First contact and return

Exchange a contact directly or, when asking to join, use an [invitation](admin.md#joining). A contact includes an endpoint id and hints such as a relay URL or direct IP address and port. An id alone does not locate a peer without address lookup. Iroh can use a working direct address immediately, or start through a relay and try a direct path. Either can carry useful work. A path that worked yesterday might fail today.

- Use `presets::Minimal` with explicit contacts and `RelayMode::Custom` for the network’s relays. Without relays use `RelayMode::Disabled`. Start with `PortmapperConfig::Disabled` so the program does not ask the router to open a port. No manual changes to a home router are required.
- Exchange updated contacts with authorised peers, including changes from `watch_addr()`. Save several independent contacts and the allowed relay choices across restarts. Treat addresses as dated hints, never as authority. Filter them before passing them to Iroh; its `MemoryLookup` can supply them by id but is not persistent storage.
- On a failed exchange, try another saved route or contact under a deadline. Recheck identity and permission. Resume by request or capture id, not by replaying the last operation blindly. Where shared decisions apply, [catch up](admin.md#after-an-absence) before serving. Report what failed and retry with increasing delays. A new invitation can refresh contacts without granting new rights.

### Who helps when direct paths fail?

Prefer the upstream `iroh-relay` server on reachable machines run by members. Being a relay operator confers no OWC role. A home peer need not run a public listener. For a development trial, members may explicitly choose [public services within their terms](../network/iroh.md#services-are-separate-choices). Do not enable outside publication, lookup or reporting as a hidden consequence of choosing a relay.

Give peers multiple independent ways back. For example, while relay A still works, distribute B’s address and persist it. A returning peer that missed the change needs a surviving contact, a fresh hint from outside the broken path or an incoming connection. Merely knowing B exists does not tell it which peers now use B. Try a saved peer id with B’s URL; that can work if the other peer has registered there. Do not assume relays share registrations.

The person running a computer chooses which relays it may contact. Others may offer alternatives, not silently authorise them. For the recovery check approve A and B in advance. Discard other relay hints before storing them, supplying them to lookup or dialling. Check actual outbound attempts, including those that do not succeed. Relay admission is the operator’s decision, separate from access to the corpus. Budget relayed copies against [local limits](peers.md#sharing-capacity). A peer may be able to return a small count but not afford to send a whole site. Compare [stream affinity](../network/iroh.md#keep-a-large-transfer-off-a-relay) for the large reply with permitting a bounded relayed transfer. Measure how long the evidence goes without a second copy as well as how many relay bytes are saved.

If all direct paths fail, a reachable relay is necessary. If no contact works, say so; do not create a new identity, conclude everyone left, or silently fall back to a company service. Independence means no **particular** service is required, not guaranteed connectivity. Demonstrate it with outside services unavailable.

## What a peer can observe

A successful reply, a refusal for lack of disk and a timeout are three different outcomes. Start with the outcomes of real work. No peer needs weeks of observations to accept its first crawl or copy.

When choosing long-lived holders, ask whether history improves the number of readable copies or the time to repair them. A [peer factsheet](../network/requirements.md#what-the-network-knows-about-each-peer) is a view, not a vote or a second network record. Join the signed member and peer ids to the member’s offers, site minimum and region, the peer’s software and platform report, and other peers’ observations. Check delivery against actual work and confirmed holdings. Keep the source and age of each fact. Do not collect diaries.

If real exchanges leave too many gaps, try occasional bounded checks of a rotating sample of peers. Compare the extra evidence with the traffic it costs before adding any failure detector.

- Record observer, target, UTC time, outcome and, where available, the selected path’s kind, remote address and round-trip estimate. A path sample is not a trace of every packet. A reply via a relay proves that exchange worked, not that a direct path is impossible.
- A timeout means that observer did not get a reply in time. A sleeping observer supplies no evidence. Preserve disagreements. Show the latest evidence, its age and coverage; report **unknown** when it cannot support a current estimate. Do not infer departure from silence.
- Keep dated batches of [peer observations](../glossary.md#peer-observation) signed by the observer for the weekly and monthly views. Include UTC hours and lengths of observed runs, not just a percentage. Two successes a day apart do not establish a day of continuous availability. A gap breaks a run. Show samples and gaps separately from estimates.
- Exchange summaries and fetch missing batches from surviving peers, including when the subject is away. Keep each observation in one immutable batch, identified by its contents and author. Forwarding never refreshes its time or adds an observer. Keep separate paths, but do not count several peers of the same member as independent members. Send a copy to another peer when possible so that losing the first peer need not lose the factsheet. Report gaps if evidence is lost. Bound history and catch-up by the measurement window. No permanent all-to-all probes or global ranking.

**Open:** [pass marks and evidence](https://github.com/ekkuleivonen/open-web-corpus/discussions/237). Agree sizes, sampling and freshness, error, recovery delay and per-peer cost **before implementing availability estimates**. Separate the cost of idle checks from catch-up. Compare with simply asking a willing peer. Do not make this a condition of trying the first exchange.

## What to test

Name a mistake OWC can make before writing a test. Do not repeat [Iroh’s transport tests](../network/iroh.md#what-the-tests-actually-cover).

| Where | What would go wrong? |
|---|---|
| Local tests, including two real endpoints | A restart changes the signer; a contact grants unintended access; a revoked peer keeps working over an existing stream; retry applies a change twice; a cut-off result looks complete. |
| Seeded examples with supplied times and outcomes | Over weeks, sleep counts as downtime, a forwarded observation counts twice, or equal totals hide different hours and run lengths. Replay the same ordered events, retain failing seeds and compare with [known histories](https://github.com/ekkuleivonen/open-web-corpus/issues/242). Measure costs at the agreed sizes. Simulated traffic is not measured socket traffic. |
| One small [Docker world](../../testworld/README.md) | The shipped peer only works because of external defaults or remembered live state. Put two peers behind separate routers, run upstream relays on the fake internet and block outside services. Recover a real reply from saved state after a change of address and loss of the first relay during an absence. Exercise stale hints, refusal of outside relays and missing contacts locally where possible. Wait for outcomes under deadlines. |

Use explicit times and messages only where OWC makes time-dependent choices. Do not simulate QUIC, rebuild routers, compare clock packages or introduce a general simulator. Keep real sockets and disk for integration and recovery. Add a world case only for a distinct failure that cannot be caught more cheaply. These network checks are planned; `make world-test` does not establish them today.
