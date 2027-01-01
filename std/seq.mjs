// The kernels of std/seq.cheby: a cast, and the cells of remembered elements
// (D-3280, D-3285).
//
// A cell holds a version and the element's state, a Cheby value. Who waits for
// whom is Cheby code over std::channel, so nothing here waits.

import { $drop, $dup, $f, $Handle, $room, $T2 } from "../runtime-js/rt.mjs";
import { checkMade } from "../runtime-js/sched.mjs";

/** A value has one form whatever its type is. */
export const sys_cast = (value) => $dup(value);

class Cell extends $Handle {
  constructor(state) {
    super();
    this.version = 0;
    /** The cell has a count of its own in it. */
    this.state = state;
  }
  /** The release takes the state after this cell, so a long sequence needs no stack. */
  $free() {
    $drop(this.state);
  }
}
Cell.prototype.$name = "Seq";

export const sys_cell = (state) => {
  const cell = new Cell(state);
  $dup(state);
  return cell;
};

export const sys_state = (cell) => {
  checkMade(cell);
  const { version, state } = cell;
  return $f(new $T2(version, $dup(state)));
};

/** `_held` is a gate that stays open until the call is over. */
export const sys_replace = (cell, version, state, _held) => {
  checkMade(cell);
  if (cell.version !== version) return false;
  $room();
  const old = cell.state;
  cell.state = $dup(state);
  cell.version = version + 1;
  $drop(old);
  return true;
};
