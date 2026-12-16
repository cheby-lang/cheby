// The network of a case of a property (D-2219 to D-2224): std::net's sockets
// made of data and of the case's fibers, on every host. std/net.mjs hands the
// kernels of a case to `CaseNet`, and its handles have the methods of the real
// ones. Once the case has ended they go on working, without choices.
//
// The rules, the order of the choices and the lines of the report are those
// of native (crates/cheby_runtime/src/sched/case/net.rs).

import { closed, CONNECTION_REFUSED, CONNECTION_RESET, ADDRESS_IN_USE, failure } from "./ioerror.mjs";
import { BLOCK, ended, LineReader } from "./reader.mjs";
import { $f, $Handle, $ok, $P } from "./rt.mjs";
import { checkCancel, current, enqueue, firstParked, Queue, self, serve, stopTimer } from "./sched.mjs";
import { done } from "./stream.mjs";

/** The first port that port 0 gives. */
const FIRST_PORT = 49_152;
const LAST_PORT = 65_535;

/** How many connections wait for an `accept`. One more waits in its `connect`. */
const BACKLOG = 128;

/** Into how many pieces a write is cut at most. */
const MOST_PIECES = 8;

/** How late a piece of a write arrives, as seconds, nanoseconds and text. */
const DELAYS = [
  [0, 0, "0s"],
  [0, 1_000_000, "1ms"],
  [0, 10_000_000, "10ms"],
  [0, 100_000_000, "100ms"],
  [1, 0, "1s"],
  [10, 0, "10s"],
  [60, 0, "60s"],
];

const refused = failure(CONNECTION_REFUSED);
const reset = failure(CONNECTION_RESET);
const inUse = failure(ADDRESS_IN_USE);

// Waiting

/**
 * Runs a kernel that may wait more than once: a generator that yields each
 * time it has prepared a wait. The `yield` gives what the wait was won with.
 * When the wait is cancelled, the generator returns, so its `finally` blocks
 * run. The result is the generator's, or `$P`.
 */
const run = (steps, won) => {
  const { done: isOver, value } = steps.next(won);
  if (isOver) return value;
  const { w } = self();
  w.finish = ({ value: next }) => run(steps, next);
  w.cancel = () => steps.return();
  return $P;
};

/** What a wait is won with when its queue is given up. */
const CLOSED = null;
const SERVED = true;

/** Prepares a wait in `queue`. The caller yields. */
const wait = (queue, op) => {
  const w = current();
  w.op = op;
  enqueue(queue, w);
};

const serveFirst = (queue) => {
  const first = firstParked(queue);
  if (first !== null) serve(first, SERVED);
  return first !== null;
};

const giveUp = (queue) => {
  for (let e = firstParked(queue); e !== null; e = firstParked(queue)) serve(e, CLOSED);
};

// Connections

/** The bytes on their way to one end, and who waits for them. */
class Flow {
  constructor() {
    /** What has arrived and is unread. */
    this.data = new LineReader();
    /** Reads run one after the other: who has the turn, and who waits for it. */
    this.isReading = false;
    this.readers = new Queue();
    /** The read that waits for bytes. */
    this.starved = new Queue();
    /** The same for the writes, and the one that waits for room. */
    this.isWriting = false;
    this.writers = new Queue();
    this.room = new Queue();
    /** The pieces that arrive later, and those behind them, in their order. */
    this.flying = [];
  }

  /** How many bytes are written and unread. */
  get unread() {
    return this.flying.reduce((sum, piece) => sum + piece.size, this.data.length);
  }

  /** Adds `block`, which goes with the delayed `piece` while that has not arrived. */
  put(block, piece) {
    if (piece !== null && this.flying.includes(piece)) {
      piece.add(block);
    } else if (this.flying.length === 0) {
      this.data.push(block);
      serveFirst(this.starved);
    } else {
      // It cannot arrive before what was written earlier.
      const behind = new Piece(this);
      behind.add(block);
      behind.isDue = true;
      this.flying.push(behind);
    }
  }

  /** Moves the pieces that are due from the front to the data. */
  land() {
    let hasLanded = false;
    while (this.flying.length > 0 && this.flying[0].isDue) {
      const piece = this.flying.shift();
      stopTimer(piece.timer);
      for (const block of piece.blocks) this.data.push(block);
      hasLanded = true;
    }
    if (hasLanded) serveFirst(this.starved);
  }

  /** Every piece arrives now. */
  flush() {
    for (const piece of this.flying) piece.isDue = true;
    this.land();
  }

  /** Drops what nobody has read. Whether there was something. */
  dropUnread() {
    const hadSome = this.unread > 0;
    for (const { timer } of this.flying) stopTimer(timer);
    this.flying = [];
    this.data.clear();
    return hadSome;
  }

  passReadTurn() {
    if (!serveFirst(this.readers)) this.isReading = false;
  }

  passWriteTurn() {
    if (!serveFirst(this.writers)) this.isWriting = false;
  }

  /** Wakes everyone who waits here but for a turn to read, which the read passes on. */
  giveUpAll() {
    giveUp(this.starved);
    giveUp(this.writers);
    giveUp(this.room);
  }
}

/** A piece of a write that has not arrived. */
class Piece {
  constructor(flow) {
    this.flow = flow;
    this.blocks = [];
    this.size = 0;
    this.isDue = false;
    this.timer = null;
  }

  add(block) {
    this.blocks.push(block);
    this.size += block.length;
  }
}

/** The time of `piece` has come. */
const arrives = (piece) => {
  piece.timer = null;
  piece.isDue = true;
  piece.flow.land();
};

/** One end of a connection, as a socket keeps it. */
class End {
  constructor() {
    this.peer = null;
    /** What it reads. */
    this.incoming = new Flow();
    this.isClosed = false;
    /** Whether its writing side is closed. */
    this.isShut = false;
    this.isReset = false;
  }

  /** The `Err` of every operation on this end, or null. */
  get failure() {
    return this.isClosed ? closed : this.isReset ? reset : null;
  }

  get writeFailure() {
    return this.failure ?? (this.isShut || this.peer.isClosed ? reset : null);
  }

  /** Closes it. The peer is reset when this end has not read everything. */
  close() {
    this.isClosed = true;
    if (this.incoming.dropUnread()) this.peer.isReset = true;
    this.giveUpAll();
  }

  /** A fault resets both ends. */
  reset() {
    for (const end of [this, this.peer]) {
      end.isReset = true;
      end.incoming.dropUnread();
    }
    this.giveUpAll();
  }

  giveUpAll() {
    this.incoming.giveUpAll();
    this.peer.incoming.giveUpAll();
  }
}

/** A connection's two ends: the one that connects, and the one that accepts. */
const newPair = () => {
  const client = new End();
  const server = new End();
  client.peer = server;
  server.peer = client;
  return { client, server };
};

const READ = "net::read_bytes";
const WRITE = "net::write_bytes";
const SHUTDOWN = "net::shutdown_write";

/** The handle `net::Connection` of a case. */
class CaseConnection extends $Handle {
  constructor(net, end) {
    super();
    this.net = net;
    this.end = end;
  }

  get closed() {
    return this.end.isClosed;
  }

  stop() {
    this.end.close();
  }

  $free() {
    if (!this.closed) this.stop();
  }

  read(limit) {
    return run(this.reading(Math.min(Math.max(limit, 1), BLOCK)));
  }

  write(data) {
    return run(data.length === 0 ? this.writingNothing() : this.writing(data));
  }

  shutdown() {
    return run(this.shuttingDown());
  }

  *reading(most) {
    const { end } = this;
    const { incoming } = end;
    if (end.failure === null && this.isResetByFault(READ)) return reset;
    for (;;) {
      if (end.isClosed) return closed;
      if (!incoming.isReading) {
        incoming.isReading = true;
        break;
      }
      if ((yield wait(incoming.readers, READ)) === SERVED) break;
    }
    try {
      for (;;) {
        const result = this.take(this.chooseSize(most));
        if (result !== null) return result;
        yield wait(incoming.starved, READ);
      }
    } finally {
      incoming.passReadTurn();
    }
  }

  /** The result of a read of at most `most` bytes, or null while it has to wait. */
  take(most) {
    const { end } = this;
    const { incoming, peer } = end;
    if (end.isClosed) return closed;
    if (incoming.data.length > 0) {
      const result = incoming.data.bytes(most);
      serveFirst(incoming.room);
      return result;
    }
    if (incoming.flying.length > 0) return null;
    if (end.isReset) return reset;
    return peer.isShut || peer.isClosed ? ended : null;
  }

  /** How many bytes a read takes: a short read is a choice of the case. */
  chooseSize(most) {
    const n = Math.min(this.end.incoming.data.length, most);
    const choice = this.net.world.chooseForNet(
      n,
      READ,
      (less, op, place) => `  short read at ${place} in ${op}: ${n - less} of ${n} bytes\n`,
    );
    return choice === 0 ? most : n - choice;
  }

  *writing(data) {
    const { end, net } = this;
    const { incoming: flow } = end.peer;
    if (end.writeFailure === null && this.isResetByFault(WRITE)) return reset;
    const failed = yield* this.takeWriteTurn(WRITE, () => end.writeFailure);
    if (failed !== null) return failed;
    try {
      const pieces = this.choosePieces(data.length);
      const size = Math.floor(data.length / pieces);
      const longer = data.length % pieces;
      let start = 0;
      for (let i = 0; i < pieces; i++) {
        if (i > 0) {
          if (net.world.pause(WRITE)) yield;
          checkCancel();
        }
        if (end.writeFailure !== null) return end.writeFailure;
        const delay = this.chooseDelay(i + 1);
        const stop = start + size + (i < longer ? 1 : 0);
        const error = yield* this.deliver(flow, data.subarray(start, stop), delay);
        if (error !== null) return error;
        start = stop;
      }
      return done;
    } finally {
      flow.passWriteTurn();
    }
  }

  /** Writes `piece`, which arrives after `delay`, as there is room for it. */
  *deliver(flow, piece, delay) {
    const { end, net } = this;
    let rest = piece;
    let flying = null;
    for (;;) {
      if (end.writeFailure !== null) return end.writeFailure;
      const size = Math.min(BLOCK - flow.unread, rest.length);
      if (size > 0) {
        // A copy, so that nobody changes the bytes on their way.
        const block = rest.slice(0, size);
        rest = rest.subarray(size);
        if (delay !== DELAYS[0] && flying === null && !net.isCleared) {
          const [seconds, nanoseconds] = delay;
          flying = new Piece(flow);
          flying.add(block);
          flying.timer = net.world.arm(seconds, nanoseconds, arrives, flying, WRITE);
          flow.flying.push(flying);
          net.flows.add(flow);
        } else {
          flow.put(block, flying);
        }
      }
      if (rest.length === 0) return null;
      yield wait(flow.room, WRITE);
    }
  }

  *writingNothing() {
    const { end } = this;
    const failed = yield* this.takeWriteTurn(WRITE, () => (end.isClosed ? closed : null));
    if (failed !== null) return failed;
    end.peer.incoming.passWriteTurn();
    return done;
  }

  *shuttingDown() {
    const { end } = this;
    const { incoming } = end.peer;
    const failed = yield* this.takeWriteTurn(SHUTDOWN, () => end.failure);
    if (failed !== null) return failed;
    end.isShut = true;
    giveUp(incoming.starved);
    incoming.passWriteTurn();
    return done;
  }

  /** Waits for the turn to write. The result is what `fails` gives meanwhile, or null. */
  *takeWriteTurn(op, fails) {
    const { incoming: flow } = this.end.peer;
    for (;;) {
      const error = fails();
      if (error !== null) return error;
      if (!flow.isWriting) {
        flow.isWriting = true;
        return null;
      }
      if ((yield wait(flow.writers, op)) === SERVED) return null;
    }
  }

  /** Into how many pieces a write of `size` bytes is cut. */
  choosePieces(size) {
    const line = (choice, op, place) =>
      `  pieces at ${place} in ${op}: ${size} bytes in ${choice + 1} pieces\n`;
    return this.net.world.chooseForNet(Math.min(size, MOST_PIECES), WRITE, line) + 1;
  }

  chooseDelay(piece) {
    const { world } = this.net;
    if (!world.faults) return DELAYS[0];
    const line = (choice, op, place) =>
      `  delay at ${place} in ${op}: piece ${piece} arrives after ${DELAYS[choice][2]}\n`;
    return DELAYS[world.chooseForNet(DELAYS.length, WRITE, line)];
  }

  isResetByFault(op) {
    const { world } = this.net;
    if (!world.faults) return false;
    const line = (_, name, place) => `  reset at ${place} in ${name}\n`;
    if (world.chooseForNet(2, op, line) === 0) return false;
    this.end.reset();
    return true;
  }
}
CaseConnection.prototype.$name = "Connection";

// Listeners

/** The handle `net::Listener` of a case. */
class CaseListener extends $Handle {
  constructor(net, host, port) {
    super();
    this.net = net;
    this.host = host;
    this.port = port;
    this.closed = false;
    /** The ends of connections that nobody has accepted. */
    this.backlog = [];
    this.accepts = new Queue();
    /** Those that connect and wait until the backlog has room. */
    this.connects = new Queue();
  }

  accept() {
    return run(this.accepting());
  }

  *accepting() {
    if (this.closed) return closed;
    let end = this.backlog.shift();
    if (end === undefined) {
      end = yield wait(this.accepts, "net::accept");
      if (end === CLOSED) return closed;
    } else {
      const next = firstParked(this.connects);
      if (next !== null) {
        const { client, server } = newPair();
        this.backlog.push(server);
        serve(next, client);
      }
    }
    return $f($ok(new CaseConnection(this.net, end)));
  }

  /** The client's end of a new connection, or null when the backlog is full. */
  arrive() {
    const waiter = firstParked(this.accepts);
    if (waiter === null && this.backlog.length >= BACKLOG) return null;
    const { client, server } = newPair();
    if (waiter === null) this.backlog.push(server);
    else serve(waiter, server);
    return client;
  }

  stop() {
    this.closed = true;
    giveUp(this.accepts);
    giveUp(this.connects);
    this.net.unbind(this);
    // Nobody will accept these.
    const { backlog } = this;
    this.backlog = [];
    for (const end of backlog) {
      end.isClosed = true;
      end.peer.isReset = true;
      end.incoming.dropUnread();
      end.giveUpAll();
    }
  }

  $free() {
    if (!this.closed) this.stop();
  }
}
CaseListener.prototype.$name = "Listener";

// Addresses

/** The host of an address that stands for every address of the machine. */
const ANY = "";
const LOOPBACK = "localhost";

const V4 = /^(0|[1-9]\d{0,2})(\.(0|[1-9]\d{0,2})){3}$/;
const V6 = /^[\da-f:.]*:[\da-f:.]*$/i;

/** The address that `host` writes, in one form for each address, or null for a name. */
const addressOf = (host) => {
  if (V4.test(host)) return host.split(".").every((part) => Number(part) < 256) ? host : null;
  if (!V6.test(host) || !URL.canParse(`http://[${host}]/`)) return null;
  const address = new URL(`http://[${host}]/`).hostname.slice(1, -1);
  const mapped = /^::ffff:([\da-f]+):([\da-f]+)$/.exec(address);
  if (mapped === null) return address;
  // An IPv4 address in the form of IPv6 is that address.
  const [high, low] = [parseInt(mapped[1], 16), parseInt(mapped[2], 16)];
  return [high >> 8, high & 255, low >> 8, low & 255].join(".");
};

/** The key of `host`. There is no name service, so a name is equal only to itself. */
const hostKey = (host) => {
  const address = addressOf(host);
  if (address === null) return host.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
  if (address === "0.0.0.0" || address === "::") return ANY;
  return address === "127.0.0.1" || address === "::1" ? LOOPBACK : address;
};

/** The network of the case `world`. std/net.mjs checks the addresses. */
export class CaseNet {
  constructor(world) {
    this.world = world;
    /** The open listeners, by their port and then by their host. */
    this.bound = new Map();
    this.nextPort = FIRST_PORT;
    /** The flows that had a delayed piece. */
    this.flows = new Set();
    /** Whether the case has ended. */
    this.isCleared = false;
  }

  listen(host, wanted) {
    const key = hostKey(host);
    let port = wanted;
    while (port === 0) {
      if (this.nextPort > LAST_PORT) return inUse;
      if (!this.bound.has(this.nextPort)) port = this.nextPort;
      this.nextPort++;
    }
    const hosts = this.bound.get(port);
    if (hosts !== undefined && (key === ANY || hosts.has(key) || hosts.has(ANY))) return inUse;
    const listener = new CaseListener(this, key, port);
    if (hosts === undefined) this.bound.set(port, new Map([[key, listener]]));
    else hosts.set(key, listener);
    return $f($ok(listener));
  }

  unbind({ port, host }) {
    const hosts = this.bound.get(port);
    if (hosts === undefined) return;
    hosts.delete(host);
    if (hosts.size === 0) this.bound.delete(port);
  }

  find(key, port) {
    const hosts = this.bound.get(port);
    return hosts === undefined ? undefined : (hosts.get(key) ?? hosts.get(ANY));
  }

  connect(host, port) {
    return run(this.connecting(hostKey(host), port));
  }

  *connecting(key, port) {
    const op = "net::connect";
    const listener = this.find(key, port);
    if (listener === undefined) return refused;
    if (this.world.faults) {
      const line = (_, name, place) => `  refused at ${place} in ${name}\n`;
      if (this.world.chooseForNet(2, op, line) !== 0) return refused;
    }
    const end = listener.arrive() ?? (yield wait(listener.connects, op));
    if (end === CLOSED) return refused;
    return $f($ok(new CaseConnection(this, end)));
  }

  /** The case has ended: its names are free, and what is on its way arrives. */
  clear() {
    this.isCleared = true;
    this.bound.clear();
    for (const flow of this.flows) flow.flush();
    this.flows.clear();
  }
}
