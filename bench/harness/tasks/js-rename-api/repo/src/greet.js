import { getUsr } from "./store.js";
export function greet(id) {
  const u = getUsr(id);
  return u ? `Hello, ${u.name}!` : "Hello, stranger!";
}
