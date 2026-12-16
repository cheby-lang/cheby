// The failures of IO kernels: the pairs of a kind and a message that
// `io::from_os` reads (D-986), and the texts of the operating system's
// errors, which are native's (D-345). Node and Bun have libuv's texts
// instead, so the texts are written here.

import { $err, $T2 } from "./rt.mjs";

// The kinds, with the numbers of std/io.cheby.
export const NOT_FOUND = 1;
export const PERMISSION_DENIED = 2;
export const INVALID_DATA = 3;
export const ALREADY_EXISTS = 4;
export const IS_A_DIRECTORY = 5;
export const NOT_A_DIRECTORY = 6;
export const DIRECTORY_NOT_EMPTY = 7;
export const CONNECTION_REFUSED = 8;
export const CONNECTION_RESET = 9;
export const ADDRESS_IN_USE = 10;
export const HOST_NOT_FOUND = 11;
export const CLOSED = 12;
export const INVALID_INPUT = 13;
export const BROKEN_PIPE = 14;
export const UNSUPPORTED = 15;
export const OTHER = 0;

/** `Err` of the pair of `kind` and `message`. A kind with a fixed text has no message. */
export const failure = (kind, message = "") => $err(new $T2(kind, message));

/** Failures without a message, shared. */
export const closed = failure(CLOSED);
export const invalidInput = failure(INVALID_INPUT);
export const invalidData = failure(INVALID_DATA);
/** What every IO kernel gives in a browser (D-2274). */
export const unsupported = failure(UNSUPPORTED);

/** The texts of Linux's C library, by the names that Node and Bun report. */
const texts = {
  E2BIG: "Argument list too long",
  EACCES: "Permission denied",
  EADDRINUSE: "Address already in use",
  EADDRNOTAVAIL: "Cannot assign requested address",
  EAFNOSUPPORT: "Address family not supported by protocol",
  EAGAIN: "Resource temporarily unavailable",
  EALREADY: "Operation already in progress",
  EBADF: "Bad file descriptor",
  EBUSY: "Device or resource busy",
  ECANCELED: "Operation canceled",
  ECHILD: "No child processes",
  ECONNABORTED: "Software caused connection abort",
  ECONNREFUSED: "Connection refused",
  ECONNRESET: "Connection reset by peer",
  EDESTADDRREQ: "Destination address required",
  EDQUOT: "Disk quota exceeded",
  EEXIST: "File exists",
  EFAULT: "Bad address",
  EFBIG: "File too large",
  EHOSTDOWN: "Host is down",
  EHOSTUNREACH: "No route to host",
  EILSEQ: "Invalid or incomplete multibyte or wide character",
  EINTR: "Interrupted system call",
  EINVAL: "Invalid argument",
  EIO: "Input/output error",
  EISCONN: "Transport endpoint is already connected",
  EISDIR: "Is a directory",
  ELOOP: "Too many levels of symbolic links",
  EMFILE: "Too many open files",
  EMLINK: "Too many links",
  EMSGSIZE: "Message too long",
  ENAMETOOLONG: "File name too long",
  ENETDOWN: "Network is down",
  ENETUNREACH: "Network is unreachable",
  ENFILE: "Too many open files in system",
  ENOBUFS: "No buffer space available",
  ENODATA: "No data available",
  ENODEV: "No such device",
  ENOENT: "No such file or directory",
  ENOEXEC: "Exec format error",
  ENOMEM: "Cannot allocate memory",
  ENONET: "Machine is not on the network",
  ENOPROTOOPT: "Protocol not available",
  ENOSPC: "No space left on device",
  ENOSYS: "Function not implemented",
  ENOTCONN: "Transport endpoint is not connected",
  ENOTDIR: "Not a directory",
  ENOTEMPTY: "Directory not empty",
  ENOTSOCK: "Socket operation on non-socket",
  ENOTSUP: "Operation not supported",
  ENOTTY: "Inappropriate ioctl for device",
  ENXIO: "No such device or address",
  EOVERFLOW: "Value too large for defined data type",
  EPERM: "Operation not permitted",
  EPIPE: "Broken pipe",
  EPROTO: "Protocol error",
  EPROTONOSUPPORT: "Protocol not supported",
  EPROTOTYPE: "Protocol wrong type for socket",
  ERANGE: "Numerical result out of range",
  EREMOTEIO: "Remote I/O error",
  EROFS: "Read-only file system",
  ESHUTDOWN: "Cannot send after transport endpoint shutdown",
  ESOCKTNOSUPPORT: "Socket type not supported",
  ESPIPE: "Illegal seek",
  ESRCH: "No such process",
  ESTALE: "Stale file handle",
  ETIMEDOUT: "Connection timed out",
  ETXTBSY: "Text file busy",
  EXDEV: "Invalid cross-device link",
};

/** The texts of macOS that differ. */
const macTexts = {
  EADDRNOTAVAIL: "Can't assign requested address",
  EAFNOSUPPORT: "Address family not supported by protocol family",
  EBUSY: "Resource busy",
  EDQUOT: "Disc quota exceeded",
  EILSEQ: "Illegal byte sequence",
  EISCONN: "Socket is already connected",
  ENODATA: "No message available on STREAM",
  ENODEV: "Operation not supported by device",
  ENOTCONN: "Socket is not connected",
  ENXIO: "Device not configured",
  EOVERFLOW: "Value too large to be stored in data type",
  ERANGE: "Result too large",
  ESHUTDOWN: "Can't send after socket shutdown",
  ESTALE: "Stale NFS file handle",
  ETIMEDOUT: "Operation timed out",
  EXDEV: "Cross-device link",
};

const isMac = typeof process === "object" && process.platform === "darwin";

/** The operating system's text for the host's error `e`. */
export const osText = (e) => {
  const code = e.code;
  const text = (isMac ? macTexts[code] : undefined) ?? texts[code];
  // An error that no system call gives, such as one of OpenSSL, has only the
  // host's own words.
  return text ?? String(e.message ?? e);
};

/** `Err` for a system call's error that has no kind of its own. */
export const otherFailure = (e) => failure(OTHER, osText(e));

/**
 * `Err` for the error `e` of a standard stream or of one of std::io's file
 * functions, which tell apart fewer kinds than std::file (D-573).
 */
export const streamFailure = (e) => {
  const code = e.code;
  if (code === "ENOENT") return failure(NOT_FOUND);
  if (code === "EACCES" || code === "EPERM") return failure(PERMISSION_DENIED);
  return otherFailure(e);
};

/** The kinds of the errors of sockets (D-981, D-1000). */
const netKinds = {
  ECONNREFUSED: CONNECTION_REFUSED,
  ECONNRESET: CONNECTION_RESET,
  ECONNABORTED: CONNECTION_RESET,
  EPIPE: CONNECTION_RESET,
  EADDRINUSE: ADDRESS_IN_USE,
};

/** `Err` for the error `e` of a socket. */
export const netFailure = (e) => {
  const kind = netKinds[e.code];
  return kind === undefined ? otherFailure(e) : failure(kind);
};

/** `Err` for the error `e` of listening on a port. */
export const listenFailure = (e) =>
  e.code === "EACCES" || e.code === "EPERM" ? failure(PERMISSION_DENIED) : netFailure(e);

/** The kinds of the errors of files and directories (D-981). */
const fileKinds = {
  ENOENT: NOT_FOUND,
  EACCES: PERMISSION_DENIED,
  EPERM: PERMISSION_DENIED,
  EEXIST: ALREADY_EXISTS,
  EISDIR: IS_A_DIRECTORY,
  ENOTDIR: NOT_A_DIRECTORY,
  ENOTEMPTY: DIRECTORY_NOT_EMPTY,
};

/** The kind of the error `e` of a file or directory. */
export const fileKind = (e) => fileKinds[e.code] ?? OTHER;

/** `Err` for the error `e` of a file or directory. */
export const osFailure = (e) => {
  const kind = fileKind(e);
  return kind === OTHER ? otherFailure(e) : failure(kind);
};
