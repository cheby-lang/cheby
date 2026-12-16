// The types of `program.mjs` and of a bundle, for a TypeScript program that
// starts a Cheby program itself (§13.1, D-2254). The build writes this file
// next to them.

/** A piece of standard input. A string is encoded as UTF-8. */
export type Chunk = string | ArrayBuffer | ArrayBufferView;

/** A stream that is read with a reader, such as a `ReadableStream`. */
export interface ChunkStream {
  getReader(): {
    read(): Promise<{ done: boolean; value?: Chunk | undefined }>;
  };
}

/** What a run of the program sees instead of its host's own. */
export interface RunOptions {
  /** Gets what the program prints, in finished lines or when it flushes. */
  stdout?: ((text: string) => void) | undefined;
  /** Gets what the program writes to standard error. */
  stderr?: ((text: string) => void) | undefined;
  /** What the program reads, whole or in pieces. */
  stdin?: Chunk | Iterable<Chunk> | AsyncIterable<Chunk> | ChunkStream | undefined;
  /** The program's arguments, without its name. */
  args?: readonly string[] | undefined;
  /** The environment variables. */
  env?: { readonly [name: string]: string | undefined } | undefined;
}

/**
 * Starts the program and gives its exit status when it ends. The host's
 * process goes on. A call while a run is under way is rejected.
 */
export function run(options?: RunOptions): Promise<number>;
