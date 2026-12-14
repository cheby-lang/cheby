---
status: accepted
date: 2026-11-22
log: D-1832
---

# A case is a closed, controlled world

Every case of a property runs with its fibers acting one at a time. Which fiber acts next is a recorded choice, like a drawn value. Time inside a case is virtual, its network is simulated, and a handle made outside the case cannot be used inside it. The other tests of the run still go on in parallel.

Data in Cheby is immutable, so one fiber can affect another only through a handle: a channel, a selector, a join, a file, a socket, a timer or a standard stream. Any parallel run therefore behaves like some order of the operations on handles. Choosing that order reaches every behavior of the code, and recording the choices makes a failing order replay and shrink. A deadlock under some order becomes a failure of the case, reported with the fewest switches that cause it (D-1838).

## Considered options

- Control only on request, with the real scheduler for plain properties: no runtime work for them, but a plain property that spawns does not replay, so its shrinking is unreliable, and `draw` could not work on a spawned fiber.
- Always controlled, with one fixed order unless a property asks for drawn orders: deterministic, but two modes to explain, and a race is found only where someone asked.
- Always controlled, with every decision drawn: chosen. A case with one fiber has no decisions and pays nothing.
- Real sockets inside a case, with a check that a replay made the same decisions: the operating system decides when a socket is ready, so such a case can fail to replay now and then.

## Consequences

- The runtime gains a new unit beside a root: a case, with its own group, capture, clock, timers and network (D-1836, D-1839, D-1842).
- The fibers of a case never run on several cores, so a property is not a way to measure parallel speed.
- A fixture that a test starts before its property, such as a worker pool, cannot serve the property. Each case starts its own (D-1840).
- Inside a case `fiber::timeout` cannot stop code that reaches no decision point, as on JS (D-1837).
- A timer fires only when no fiber can act, unless the property asks for timer races, because safety-net timeouts would otherwise fail properties on orders that no machine produces (D-1836).
- Decision points differ on JS, so a recorded schedule belongs to the target that wrote it (D-1835).
- D-724's rule that a deadlock cannot be caught now has one exception, which is std's own runner.
