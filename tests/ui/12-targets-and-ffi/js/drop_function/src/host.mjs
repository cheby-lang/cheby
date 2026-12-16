export const open = (name) => ({ name });
export const nothing = () => null;
export const nameOf = (handle) => handle.name;

const names = [];
export const close = (handle) => {
  names.push(handle.name);
};
export const closed = () => `[${names}]`;
