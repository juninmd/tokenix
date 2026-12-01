"""Bug fix with a failing test: the last page of a listing is lost."""

from _lib import replace, shop, write

KIND = "bugfix"
SCOPE = ("shop/",)
PROMPT = """
tests/test_paging.py is failing. Find the bug in the code under shop/ and fix it.
Do not change the tests.
"""

BUGGY = "    pages = len(items) // per_page\n"
FIXED = "    pages = (len(items) + per_page - 1) // per_page\n"


def build(repo):
    shop(repo, seed=11)
    write(repo, "shop/catalog/paging.py", '''
        """Split a listing into pages."""


        def page_count(items, per_page):
            """How many pages `items` fill."""
            if per_page <= 0:
                raise ValueError("per_page must be positive")
            pages = len(items) // per_page
            return max(pages, 1)


        def paginate(items, page, per_page):
            """Return the items on `page` (1-based), or [] past the end."""
            if page < 1:
                raise ValueError("page starts at 1")
            if page > page_count(items, per_page):
                return []
            start = (page - 1) * per_page
            return items[start : start + per_page]
        ''')
    write(repo, "tests/test_paging.py", '''
        from shop.catalog.paging import paginate


        def test_first_page():
            assert paginate(list(range(10)), 1, 4) == [0, 1, 2, 3]


        def test_last_partial_page():
            assert paginate(list(range(10)), 3, 4) == [8, 9]
        ''')


def hidden(dest):
    write(dest, "test_hidden_paging.py", '''
        import pytest

        from shop.catalog.paging import page_count, paginate


        @pytest.mark.parametrize("n, per, pages", [(0, 5, 1), (1, 5, 1), (5, 5, 1), (6, 5, 2), (10, 4, 3), (12, 4, 3)])
        def test_page_count(n, per, pages):
            assert page_count(list(range(n)), per) == pages


        def test_every_item_appears_exactly_once():
            items = list(range(23))
            seen = []
            for page in range(1, page_count(items, 5) + 1):
                seen += paginate(items, page, 5)
            assert seen == items


        def test_past_the_end_is_empty():
            assert paginate(list(range(10)), 4, 4) == []


        def test_bad_arguments_still_raise():
            with pytest.raises(ValueError):
                paginate([1], 0, 5)
            with pytest.raises(ValueError):
                page_count([1], 0)
        ''')


def solve(repo):
    replace(repo, "shop/catalog/paging.py", BUGGY, FIXED)
