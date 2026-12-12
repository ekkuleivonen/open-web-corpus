# What we learned about the world

*These are facts about home connections, routers and libraries, found while building the first network. They are not design. A new design should expect them, whatever it does about them.*

## Home routers and connections

- A home router lets a machine inside call out, and lets in only answers to what went out. By default nobody can call a computer at home.
- Many home routers open a port when a program asks them to, through UPnP. A router that restarts can drop that opening without telling anyone.
- Many home connections get a new outside address now and then.
- On some connections, carrier-grade NAT, different peers see different outside addresses for the same computer.
- Most home routers keep the same outside address and port for a computer whatever it calls. Two computers behind such routers can then reach each other by calling each other at the same moment. Some routers give a new port for each destination, and then that does not work.
- A router can drop a connection without telling either side. The first message sent on it afterwards is lost.
- With IPv6 a computer often has an outside address of its own, but its firewall can still refuse calls.

## libp2p

- QUIC in libp2p needs one listening UDP socket for each address family, IPv4 and IPv6, for the outside address seen from one connection to be usable for another.
- When two peers hold two connections to each other, libp2p sends each request on one of them, chosen by the request's number. A request sent on a connection that is about to close is lost. This lost real requests while a check of reach briefly opened a second connection (issues #164, #192 and #227).

## Tests

- A test that waits a fixed pause, or counts log lines after a pause, fails by chance on a busy machine (issues #198 and #200). A test waits for the thing itself, under a bound.
- Days of peers coming and going cannot be tested on the wall clock. The first network's catalogue kept time, messages and disk outside its own logic, and its tests ran many random seeds quickly because of that.
