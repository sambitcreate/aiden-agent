import * as store from "../store.js";
export function report(ids) {
  return ids.map((id) => store.getUsr(id)?.name ?? "?").join(",");
}
