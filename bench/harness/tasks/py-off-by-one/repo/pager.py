def paginate(items, page, per_page):
    """Return the items on 1-based page `page`."""
    if page < 1 or per_page < 1:
        raise ValueError("page and per_page must be >= 1")
    start = (page - 1) * per_page
    end = start + per_page - 1
    return items[start:end]


def page_count(items, per_page):
    return (len(items) + per_page - 1) // per_page
