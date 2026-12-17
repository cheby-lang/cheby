const input = document.getElementById("cheby-search");
const results = document.getElementById("cheby-results");
const contents = document.getElementById("cheby-contents");
const limit = 50;

// Names that start with the text come first, then names and paths that
// have it.
function find(text) {
  const wanted = text.toLowerCase();
  const rank = ([name, module]) => {
    const low = name.toLowerCase();
    if (low === wanted) return 0;
    if (low.startsWith(wanted)) return 1;
    if (low.includes(wanted)) return 2;
    return `${module}::${name}`.toLowerCase().includes(wanted) ? 3 : 4;
  };
  return items
    .map((item) => [rank(item), item])
    .filter(([at]) => at < 4)
    .sort(([a], [b]) => a - b)
    .slice(0, limit)
    .map(([, item]) => item);
}

function show() {
  const text = input.value.trim();
  contents.hidden = text !== "";
  results.hidden = text === "";
  results.replaceChildren();
  if (text === "") return;
  for (const [name, module, address] of find(text)) {
    const link = document.createElement("a");
    link.href = address;
    link.textContent = name;
    const where = document.createElement("span");
    where.textContent = ` ${module}`;
    const entry = document.createElement("li");
    entry.append(link, where);
    results.append(entry);
  }
  if (results.childElementCount === 0) {
    const none = document.createElement("li");
    none.textContent = "No item has this name.";
    results.append(none);
  }
}

input.hidden = false;
input.addEventListener("input", show);
input.addEventListener("keydown", (event) => {
  if (event.key === "Enter") results.querySelector("a")?.click();
  if (event.key === "Escape") {
    input.value = "";
    show();
  }
});
results.addEventListener("click", (event) => {
  if (event.target.closest("a")) {
    input.value = "";
    show();
  }
});
document.addEventListener("keydown", (event) => {
  if (event.key !== "/" || event.target === input) return;
  event.preventDefault();
  input.focus();
});
