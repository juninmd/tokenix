"""Small feature: a function with a written contract and no tests in the repo."""

from _lib import shop, write

KIND = "feature"
SCOPE = ("shop/", "tests/")
PROMPT = """
Add a function `apply_code(total_cents, code)` to shop/pricing/discounts.py.

- Codes and their rules are in shop/pricing/codes.py.
- Look the code up without regard to case or surrounding spaces.
- A "percent" code takes that percentage off; round the discount down to a whole cent.
- A "fixed" code takes that many cents off.
- A code only applies when the total is at least its `min_total`; otherwise return the total unchanged.
- The result is never below 0.
- An unknown code raises `UnknownCode`, which is already defined in discounts.py.
"""

SOLUTION = '''

def apply_code(total_cents, code):
    """Return the total after applying a discount code."""
    rule = CODES.get(code.strip().upper())
    if rule is None:
        raise UnknownCode(code)
    if total_cents < rule["min_total"]:
        return total_cents
    if rule["kind"] == "percent":
        off = total_cents * rule["value"] // 100
    else:
        off = rule["value"]
    return max(total_cents - off, 0)
'''


def build(repo):
    shop(repo, seed=23)
    write(repo, "shop/pricing/codes.py", '''
        """Discount codes. Keys are upper case; amounts are in cents."""

        CODES = {
            "SPRING15": {"kind": "percent", "value": 15, "min_total": 0},
            "BULK10": {"kind": "percent", "value": 10, "min_total": 20000},
            "WELCOME": {"kind": "fixed", "value": 500, "min_total": 0},
            "FREESHIP": {"kind": "fixed", "value": 899, "min_total": 3000},
        }
        ''')
    write(repo, "shop/pricing/discounts.py", '''
        """Applying discounts to an order total."""

        from shop.pricing.codes import CODES


        class UnknownCode(ValueError):
            """The code is not one we issued."""


        def known_codes():
            return sorted(CODES)
        ''')


def hidden(dest):
    write(dest, "test_hidden_discounts.py", '''
        import pytest

        from shop.pricing.discounts import UnknownCode, apply_code, known_codes


        def test_percent_rounds_the_discount_down():
            assert apply_code(999, "SPRING15") == 999 - 149


        def test_fixed():
            assert apply_code(2000, "WELCOME") == 1500


        def test_never_below_zero():
            assert apply_code(300, "WELCOME") == 0


        @pytest.mark.parametrize("total, expected", [(19999, 19999), (20000, 18000)])
        def test_minimum_total_for_percent(total, expected):
            assert apply_code(total, "BULK10") == expected


        @pytest.mark.parametrize("total, expected", [(2999, 2999), (3000, 2101)])
        def test_minimum_total_for_fixed(total, expected):
            assert apply_code(total, "FREESHIP") == expected


        def test_lookup_ignores_case_and_spaces():
            assert apply_code(1000, "  spring15 ") == 850


        def test_unknown_code():
            with pytest.raises(UnknownCode):
                apply_code(1000, "NOPE")


        def test_existing_helper_still_works():
            assert "WELCOME" in known_codes()
        ''')


def solve(repo):
    path = repo / "shop/pricing/discounts.py"
    path.write_text(path.read_text() + SOLUTION)
