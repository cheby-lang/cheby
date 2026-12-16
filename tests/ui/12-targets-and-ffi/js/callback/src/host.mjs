export const eachOf = (count, f) => {
  for (let i = 1; i <= count; i++) setTimeout(() => f(i), i * 10);
};
