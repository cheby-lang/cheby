// The types of "cheby:ffi", the helpers of foreign code (§12.5.2, D-2265). The
// build writes this file next to the module. For an editor, a `tsconfig.json`
// maps the name to it under `paths`.
//
// A value of a type without visible members is opaque: only the functions here
// may look into it.

declare const opaque: unique symbol;

/** An `Option<T>`. */
export interface Option<T> {
  readonly [opaque]: ["Option", T];
}

/** A `Result<T, E>`. */
export interface Result<T, E> {
  readonly [opaque]: ["Result", T, E];
}

/** A `List<T>`. */
export interface List<T> {
  readonly [opaque]: ["List", T];
}

/** A `Bytes`. */
export interface Bytes {
  readonly [opaque]: ["Bytes"];
}

/**
 * A `Float` in a generic position, such as an element of a `List<Float>`. A
 * `Float` that the signature names itself is a number.
 */
export interface Float {
  readonly [opaque]: ["Float"];
}

/** An `F32` in a generic position. */
export interface F32 {
  readonly [opaque]: ["F32"];
}

/** `Some(v)`. */
export function some<T>(v: T): Option<T>;

/** `None`. */
export function none(): Option<never>;

/** The payload of `o`, or `undefined` for `None`. */
export function optionGet<T>(o: Option<T>): T | undefined;

/** `Ok(v)`. */
export function ok<T>(v: T): Result<T, never>;

/** `Err(e)`. */
export function err<E>(e: E): Result<never, E>;

/** Whether `r` is an `Ok`. */
export function resultIsOk(r: Result<unknown, unknown>): boolean;

/** The payload of `r`, of either variant. */
export function resultGet<T, E>(r: Result<T, E>): T | E;

/** A list of the elements of `array`, which stays the caller's. */
export function listNew<T>(array: readonly T[]): List<T>;

/** The number of elements. */
export function listLength(list: List<unknown>): number;

/** The element at `i`, or `undefined` when there is none. */
export function listGet<T>(list: List<T>, i: number): T | undefined;

/** `Bytes` with a copy of `u8`. */
export function bytesNew(u8: Uint8Array): Bytes;

/** The bytes of `bytes`, which must not be written to. */
export function bytesData(bytes: Bytes): Uint8Array;

/** `x` for a generic position. */
export function floatNew(x: number): Float;

/** The number in `v`. */
export function floatGet(v: Float): number;

/** The `F32` nearest to `x`, for a generic position. */
export function f32New(x: number): F32;

/** The number in `v`. */
export function f32Get(v: F32): number;
