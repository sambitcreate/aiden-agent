def find_duplicates(records):
    """Return the emails that appear more than once (case-insensitive, trimmed),
    in the order of their *second* occurrence, each listed once, lowercased."""
    out = []
    for i, r in enumerate(records):
        e = r["email"].strip().lower()
        seen_before = False
        for j in range(i):
            if records[j]["email"].strip().lower() == e:
                seen_before = True
                break
        if seen_before and e not in out:
            out.append(e)
    return out
