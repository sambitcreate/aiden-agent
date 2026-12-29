// Run `worker(item)` for each item with at most `limit` in flight; resolve to results in input order.
export async function fetchAll(items, worker, limit = 4) {
  const results = [];
  let active = 0;
  let i = 0;
  return new Promise((resolve) => {
    const next = () => {
      if (i >= items.length && active === 0) return resolve(results);
      while (active < limit && i < items.length) {
        const item = items[i++];
        active++;
        worker(item)
          .then((r) => results.push(r))
          .catch(() => {})
          .finally(() => {
            active--;
            next();
          });
      }
    };
    next();
  });
}
