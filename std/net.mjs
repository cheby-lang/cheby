// The kernels of std::net, over the sockets of Node and Bun (D-2275). A
// browser has none (D-2274).
//
// The host accepts connections and reads ahead by itself. What no fiber has
// asked for stays with the handle, so a cancelled wait loses nothing.
//
// A case of a property has a network of its own (runtime-js/casenet.mjs),
// whose handles have the methods of the ones here.

import { $builtin, $isBrowser } from "../runtime-js/host.mjs";
import { $u8 } from "../runtime-js/bytes.mjs";
import {
  closed,
  failure,
  HOST_NOT_FOUND,
  invalidInput,
  listenFailure,
  netFailure,
  unsupported,
} from "../runtime-js/ioerror.mjs";
import { BLOCK } from "../runtime-js/reader.mjs";
import { $drop, $f, $Handle, $ok, $room, $world } from "../runtime-js/rt.mjs";
import { checkCancel, checkMade, current, decide, park, wake } from "../runtime-js/sched.mjs";
import { Alive, done, Opened, StreamInput, StreamOutput, Waiters } from "../runtime-js/stream.mjs";

const net = $builtin("net");
const tls = $builtin("tls");
const dns = $builtin("dns");

/** How many connections wait in the system until the host accepts them. */
const BACKLOG = 128;

/** The kind of a connection that TLS cannot secure, which only std::http reads. */
const NOT_SECURED = 100;
const notSecured = failure(NOT_SECURED);

const opened = new Opened();

// Handles

/** The handle `net::Connection`. */
export class Connection extends $Handle {
  constructor(socket) {
    super();
    const alive = new Alive(socket);
    this.socket = socket;
    this.input = new StreamInput(socket, alive, netFailure, true);
    this.output = new StreamOutput(socket, alive, netFailure);
    this.closed = false;
    opened.add(this);
  }

  read(limit) {
    return this.input.read((buffer) => buffer.bytes(Math.min(limit, BLOCK)), "net::read_bytes");
  }

  write(data) {
    return this.output.write(data, "net::write_bytes");
  }

  /** Closes the writing side, behind the writes under way. */
  shutdown() {
    return this.output.end("net::shutdown_write");
  }

  /** Closes the socket. Every operation on it is closed from now on. */
  stop() {
    this.closed = true;
    opened.delete(this);
    const unread = this.input.buffer.length > 0;
    this.input.close(closed);
    this.output.close(closed);
    // The system resets a connection that is closed before all that came was
    // read. Here the host has read it already.
    if (unread && this.socket.resetAndDestroy !== undefined) this.socket.resetAndDestroy();
    else this.socket.destroy();
  }

  $free() {
    if (!this.closed) this.stop();
  }
}
Connection.prototype.$name = "Connection";

/** The handle `net::Listener`. */
export class Listener extends $Handle {
  constructor(server) {
    super();
    this.server = server;
    this.port = server.address().port;
    /** Sockets that the host accepted, and `Err`s of accepting. */
    this.arrived = [];
    this.waiters = new Waiters(new Alive(server));
    this.closed = false;
    server.on("connection", (socket) => {
      // An error before a fiber has the connection is met by its first read.
      this.arrive($f($ok(new Connection(socket))));
    });
    server.on("error", (e) => this.arrive(netFailure(e)));
    opened.add(this);
  }

  accept() {
    checkCancel();
    $room();
    if (this.closed) return closed;
    if (this.arrived.length > 0) return this.arrived.shift();
    return this.waiters.park(current(), null, "net::accept");
  }

  arrive(result) {
    const waiter = this.waiters.first();
    if (waiter === null) this.arrived.push(result);
    else this.waiters.wake(waiter, result);
  }

  stop() {
    this.closed = true;
    opened.delete(this);
    this.server.close();
    this.waiters.wakeAll(closed);
    const { arrived } = this;
    this.arrived = [];
    for (const result of arrived) $drop(result);
  }

  $free() {
    if (!this.closed) this.stop();
  }
}
Listener.prototype.$name = "Listener";

/** Gives the handle in `result` to the fiber that waits, or releases it. */
const give = (w, result) => {
  if (!wake(w, result)) $drop(result);
};

// Addresses

const isAddress = (host, port) =>
  port >= 0 && port <= 65_535 && host !== "" && !host.includes("\0");

/**
 * Calls `found` with the addresses of `host`, in the order of the system, or
 * with null when there are none. It calls in a later task of the host.
 */
const resolve = (host, found) => {
  // "0::1%lo" is an address to the host and a name to the system, which finds
  // the same address.
  dns.lookup(host, { all: true, verbatim: true }, (e, addresses) => {
    found(e || addresses.length === 0 ? null : addresses.map(({ address }) => address));
  });
};

// Listening

export const sys_listen = (host, port) =>
  decide("net::listen", null, () => {
    if ($world.current !== null) {
      return isAddress(host, port) ? $world.current.net.listen(host, port) : invalidInput;
    }
    return listen(host, port);
  });

const listen = (host, port) => {
  if ($isBrowser) return unsupported;
  if (!isAddress(host, port)) return invalidInput;
  const w = current();
  let server = null;
  let cancelled = false;
  resolve(host, (addresses) => {
    if (cancelled) return;
    if (addresses === null) {
      wake(w, failure(HOST_NOT_FOUND));
      return;
    }
    server = net.createServer({ allowHalfOpen: true, noDelay: true, pauseOnConnect: true });
    const fail = (e) => wake(w, listenFailure(e));
    server.once("error", fail);
    server.listen({ host: addresses[0], port, backlog: BACKLOG, exclusive: true }, () => {
      server.off("error", fail);
      give(w, $f($ok(new Listener(server))));
    });
  });
  return park(() => {
    cancelled = true;
  }, "net::listen");
};

export const sys_local_port = (listener) => {
  checkMade(listener);
  return listener.port;
};

export const sys_accept = (listener) => decide("net::accept", listener, () => listener.accept());

export const sys_close_listener = (listener) => {
  checkMade(listener);
  if (listener.closed) return closed;
  $room();
  listener.stop();
  return done;
};

// Connecting

/**
 * Connects to `host` and `port` for the running fiber. `secure(socket, w)`
 * takes the connected socket and wakes the fiber, and returns the socket
 * that a cancellation destroys.
 */
const connect = (host, port, op, secure) => {
  if ($isBrowser) return unsupported;
  if (!isAddress(host, port)) return invalidInput;
  const w = current();
  let socket = null;
  let cancelled = false;
  const tryNext = (addresses) => {
    const [address, ...others] = addresses;
    const options = { host: address, port, allowHalfOpen: true, noDelay: true };
    const trial = net.connect({ ...options, autoSelectFamily: false });
    socket = trial;
    const fail = (e) => {
      if (cancelled) return;
      if (others.length > 0) tryNext(others);
      else wake(w, netFailure(e));
    };
    trial.once("error", fail);
    trial.once("connect", () => {
      if (cancelled) return;
      trial.off("error", fail);
      socket = secure(trial, w);
    });
  };
  resolve(host, (addresses) => {
    if (cancelled) return;
    if (addresses === null) wake(w, failure(HOST_NOT_FOUND));
    else tryNext(addresses);
  });
  return park(() => {
    cancelled = true;
    if (socket !== null) {
      socket.on("error", () => {});
      socket.destroy();
    }
  }, op);
};

const plainly = (socket, w) => {
  give(w, $f($ok(new Connection(socket))));
  return socket;
};

export const sys_connect = (host, port) =>
  decide("net::connect", null, () => {
    if ($world.current !== null) {
      return isAddress(host, port) ? $world.current.net.connect(host, port) : invalidInput;
    }
    return connect(host, port, "net::connect", plainly);
  });

/**
 * `sys_connect` with TLS on the connection. The certificate must be one for
 * `host` from an authority that the runtime trusts (D-1011). Nothing in a case
 * of a property speaks TLS.
 */
export const sys_connect_tls = (host, port) =>
  decide("net::connect", null, () =>
    $world.current === null ? connectSecurely(host, port) : notSecured,
  );

const connectSecurely = (host, port) =>
  connect(host, port, "net::connect", (socket, w) => {
    const name = net.isIP(host) === 0 ? host : "";
    const secured = tls.connect({
      socket,
      host,
      // An address is not sent to the server, and the certificate must name it.
      servername: name,
      minVersion: "TLSv1.2",
      rejectUnauthorized: true,
    });
    // A failed system call is an IO failure. The host also says ECONNRESET,
    // with no system call, when the server closes during the handshake.
    const fail = (e) => wake(w, e.syscall === undefined ? notSecured : netFailure(e));
    secured.once("error", fail);
    secured.once("secureConnect", () => {
      secured.off("error", fail);
      give(w, $f($ok(new Connection(secured))));
    });
    return secured;
  });

// Reading and writing

export const sys_read_bytes = (connection, limit) =>
  decide("net::read_bytes", connection, () => connection.read(limit));

export const sys_write_bytes = (connection, data) =>
  decide("net::write_bytes", connection, () => connection.write($u8(data)));

export const sys_shutdown_write = (connection) =>
  decide("net::shutdown_write", connection, () => connection.shutdown());

export const sys_close = (connection) => {
  checkMade(connection);
  if (connection.closed) return closed;
  $room();
  connection.stop();
  return done;
};
