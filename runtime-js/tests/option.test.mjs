// The kernel of `std::option`.

import assert from "node:assert/strict";
import { test } from "node:test";
import * as option from "../../std/option.mjs";
import { panicOf } from "./support.mjs";

test("panic_at panics at the place it is given", () => {
  const panic = panicOf(() => option.panic_at("no user", "src/main.cheby", 3, 14));
  assert.equal(panic.message, "no user");
  assert.equal(panic.location, "src/main.cheby:3:14");
});
