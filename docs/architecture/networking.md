---
topic: networking
summary: "How two peers make contact, recover and report what they observed."
decisions: [3, 34, 65, 72, 78, 81, 82]
---

# Networking

**Planned.** Start with [Iroh](../decisions/082-iroh-first.md). The integration below is **Proposed**. The first useful result is that two members can join the same network, shut their laptops, move and recognise one another again. The [facts about home connections](../network/facts.md) explain why reopening yesterday’s path is not enough. [What to take from Iroh](../network/iroh.md) links the release sources and their limits.

## One endpoint per peer

Start the endpoint in the running peer, not the desktop app or each command. Supply the [peer key](peers.md#peer-key) to Iroh’s `Endpoint` builder. Keep the endpoint and its `Router` for the peer’s lifetime. Local work must not wait for a relay or an internet connection. On stop, stop accepting work, cancel outstanding exchanges and shut down the router.

1. Give `Endpoint::connect` the contact’s `EndpointAddr` and an application protocol name (ALPN). Iroh authenticates the endpoint ids and encrypts the connection, including when a relay carries it.
2. The receiving `Router` selects a `ProtocolHandler` by ALPN. Start with one versioned OWC protocol. Use independent bidirectional streams for different requests on the same connection. Wait for the authenticated handshake, not early data.
3. The handler reads `remote_id()` and a bounded request. Check the [network id and permission](admin.md#checking-a-request) before releasing data or doing work. Cap sizes before allocating, limit concurrent work and set deadlines. A malformed request must not stop the peer. A lost stream is not proof that a change was never applied.
4. Return a result or an explicit failure. A receiver must know when the result is complete. Retry reads where safe. Check a change by its signed id before repeating it.

The router chooses a protocol, **not a peer to do work**. Placement belongs to [storage](storage.md#keeping-copies), fetching to [crawling](crawling.md#sharing-a-crawl) and planning to [queries](queries.md#one-answer-from-many-peers). Add another ALPN only for a genuinely separate protocol. Never expose the local control socket, diary or process controls to this handler.

## First contact and return

An [invitation](admin.md#joining) gives a peer somewhere to start. A contact includes an endpoint id and hints such as a relay URL or direct IP address and port. An id alone does not locate a peer without address lookup. Iroh can use a working direct address immediately, or start through a relay and try a direct path. Either can carry useful work. A path that worked yesterday might fail today.

- Use `presets::Minimal` with explicit contacts and `RelayMode::Custom` for the network’s relays. Without relays use `RelayMode::Disabled`. Start with `PortmapperConfig::Disabled` so the program does not ask the router to open a port. No manual changes to a home router are required.
- Exchange updated contacts with admitted peers, including changes from `watch_addr()`. Save several independent contacts and the allowed relay choices across restarts. Treat addresses as dated hints, never as authority. Pass them directly to Iroh; its `MemoryLookup` can supply them by id but is not persistent storage.
- On a failed exchange, try another saved route or contact under a deadline. Recheck identity, then [catch up](admin.md#after-an-absence). Report what failed and retry with increasing delays. A new invitation can refresh contacts without granting new rights.

### Who helps when direct paths fail?

Prefer the upstream `iroh-relay` server on reachable machines run by members. Being a relay operator confers no OWC role. A home peer need not run a public listener. For a development trial, members may explicitly choose [public services within their terms](../network/iroh.md#services-are-separate-choices). Do not enable outside publication, lookup or reporting as a hidden consequence of choosing a relay.

Give peers multiple independent ways back. For example, while relay A still works, distribute B’s address and persist it. A returning peer that missed the change needs a surviving contact, a fresh hint from outside the broken path or an incoming connection. Merely knowing B exists does not tell it which peers now use B. Try a saved peer id with B’s URL; that can work if the other peer has registered there. Do not assume relays share registrations. Check relay hints received from other peers against the service policy too.

If all direct paths fail, a reachable relay is necessary. If no contact works, say so; do not create a new identity, conclude everyone left, or silently fall back to a company service. Independence means no **particular** service is required, not guaranteed connectivity. Demonstrate it with outside services unavailable.

## What a peer can observe

A [peer factsheet](../network/requirements.md#what-the-network-knows-about-each-peer) is a view, not a vote or a second network record. Join the signed member and peer ids to the member’s offers, site minimum and region, the peer’s software and platform report, and other peers’ observations. Later, use the inventory and actual work to check delivery. Keep the source and age of each fact. Do not collect diaries.

Start with real exchanges. For an idle network, try occasional bounded checks of a rotating sample of peers. Compare the extra evidence with the traffic it costs before adding any failure detector.

- Record observer, target, UTC time, outcome and, where available, the selected path’s kind, remote address and round-trip estimate. A path sample is not a trace of every packet. A reply via a relay proves that exchange worked, not that a direct path is impossible.
- A timeout means that observer did not get a reply in time. A sleeping observer supplies no evidence. Preserve disagreements. Show the latest evidence, its age and coverage; report **unknown** when it cannot support a current estimate. Do not infer departure from silence.
- Keep dated batches of [peer observations](../glossary.md#peer-observation) signed by the observer for the weekly and monthly views. Include UTC hours and lengths of observed runs, not just a percentage. Two successes a day apart do not establish a day of continuous availability. A gap breaks a run. Show samples and gaps separately from estimates.
- Exchange summaries and fetch missing batches from surviving peers, including when the subject is away. Keep each observation in one immutable batch, identified by its contents and author. Forwarding never refreshes its time or adds an observer. Send a copy to another peer when possible so that losing the first peer need not lose the factsheet. Report gaps if evidence is lost. Bound history and catch-up by the measurement window. No permanent all-to-all probes or global ranking.

**Open:** [pass marks and evidence](https://github.com/ekkuleivonen/open-web-corpus/discussions/237). Agree sizes, sampling and freshness, error, recovery delay and per-peer cost **before implementing measurements**. Separate the cost of idle checks from catch-up. No choice of peers for future work is needed to pass this stage.

## What to test

Name a mistake OWC can make before writing a test. Do not repeat [Iroh’s transport tests](../network/iroh.md#what-the-tests-actually-cover).

| Where | What would go wrong? |
|---|---|
| Local tests, including two real endpoints | A restart changes the signer; a contact is mistaken for a member; a revoked peer keeps working over an existing stream; retry applies a change twice; a cut-off result looks complete. |
| Seeded examples with supplied times and outcomes | Over weeks, sleep counts as downtime, a forwarded observation counts twice, or equal totals hide different hours and run lengths. Replay the same ordered events, retain failing seeds and compare with [known histories](https://github.com/ekkuleivonen/open-web-corpus/issues/242). Measure costs at the agreed sizes. Simulated traffic is not measured socket traffic. |
| One small [Docker world](../../testworld/README.md) | The shipped peer only works because of external defaults or remembered live state. Put two peers behind separate routers, run upstream relays on the fake internet and block outside services. Check a real reply. Change an address, lose the first relay during an absence, restart with saved state and recover through a surviving contact. With none, require a useful error, then supply a fresh contact. Wait for outcomes under deadlines. |

Use explicit times and messages only where OWC makes time-dependent choices. Do not simulate QUIC, rebuild routers, compare clock packages or introduce a general simulator. Keep real sockets and disk for integration and recovery. Add a world case only for a distinct failure that cannot be caught more cheaply. These network checks are planned; `make world-test` does not establish them today.
