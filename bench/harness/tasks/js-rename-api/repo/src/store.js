const USERS = new Map([
  [1, { id: 1, name: "Ada" }],
  [2, { id: 2, name: "Linus" }],
]);
export function getUsr(id) {
  return USERS.get(id) ?? null;
}
