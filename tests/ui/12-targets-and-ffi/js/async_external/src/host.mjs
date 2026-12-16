export const later = (ms, value) =>
  new Promise((resolve) => {
    setTimeout(() => resolve(value), ms);
  });
export const rejected = async () => {
  throw new Error("not today");
};
