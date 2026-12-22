// Calls `f` with each of the two numbers, later.
export const callWith = (first, second, f) => {
  setTimeout(() => f(first), 10);
  setTimeout(() => f(second), 20);
};

// Hands the list back.
export const same = (fs) => fs;
