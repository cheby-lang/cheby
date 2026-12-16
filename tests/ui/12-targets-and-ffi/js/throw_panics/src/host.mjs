export const fail = (how) => {
  if (how === "text") throw "a text";
  throw new TypeError("a wrong type");
};
