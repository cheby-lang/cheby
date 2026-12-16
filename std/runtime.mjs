// The kernels of std/runtime.cheby. Every fiber runs on the host's one thread.

import { $cores } from "../runtime-js/host.mjs";

export const thread_count = () => 1;

export const set_thread_count = (_count) => {};

export const cpu_count = $cores;
