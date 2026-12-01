"""Rename across the codebase: every use moves, nothing else does."""

import re

from _lib import shop, write

KIND = "refactor"
SCOPE = ("shop/", "tests/")
PROMPT = """
Rename the function `calc_tax` in shop/pricing/tax.py to `compute_tax`, and
update every place that uses it, including the tests. Leave no alias under the
old name. The test suite must still pass.
"""

USERS = {
    "shop/orders/invoice.py": '''
        from shop.pricing.tax import calc_tax


        def invoice_total(net_cents, region):
            return net_cents + calc_tax(net_cents, region)
        ''',
    "shop/orders/quote.py": '''
        from shop.pricing import tax


        def quote(net_cents, region):
            return {"net": net_cents, "tax": tax.calc_tax(net_cents, region)}
        ''',
    "shop/shipping/customs.py": '''
        import shop.pricing.tax as tax_rules


        def duty_and_tax(value_cents, region):
            duty = value_cents * 3 // 100
            return duty + tax_rules.calc_tax(value_cents + duty, region)
        ''',
    "shop/catalog/labels.py": '''
        from shop.pricing.tax import calc_tax as tax_for


        def shelf_price(net_cents, region):
            return net_cents + tax_for(net_cents, region)
        ''',
    "tests/test_tax.py": '''
        from shop.catalog.labels import shelf_price
        from shop.orders.invoice import invoice_total
        from shop.orders.quote import quote
        from shop.pricing.tax import calc_tax
        from shop.shipping.customs import duty_and_tax


        def test_tax_amount():
            assert calc_tax(1000, "north") == 80


        def test_users():
            assert invoice_total(1000, "north") == 1080
            assert quote(1000, "south")["tax"] == 120
            assert duty_and_tax(1000, "north") == 30 + 82
            assert shelf_price(1000, "south") == 1120
        ''',
}


def build(repo):
    shop(repo, seed=71)
    write(repo, "shop/pricing/tax.py", '''
        """Sales tax by region."""

        RATES = {"north": 8, "south": 12}


        def calc_tax(net_cents, region):
            """Tax owed on a net amount, rounded down to a whole cent."""
            return net_cents * RATES[region] // 100


        def regions():
            return sorted(RATES)
        ''')
    for rel, text in USERS.items():
        write(repo, rel, text)


def hidden(dest):
    write(dest, "test_hidden_rename.py", '''
        import subprocess
        import sys
        from pathlib import Path

        import shop.pricing.tax as tax
        from shop.catalog.labels import shelf_price
        from shop.orders.invoice import invoice_total
        from shop.orders.quote import quote
        from shop.shipping.customs import duty_and_tax


        def test_new_name_works_and_old_one_is_gone():
            assert tax.compute_tax(1000, "north") == 80
            assert not hasattr(tax, "calc_tax")


        def test_no_mention_of_the_old_name_is_left():
            left = [str(p) for d in ("shop", "tests") for p in Path(d).rglob("*.py") if "calc_tax" in p.read_text()]
            assert left == []


        def test_users_behave_the_same():
            assert invoice_total(1000, "north") == 1080
            assert quote(1000, "south")["tax"] == 120
            assert duty_and_tax(1000, "north") == 112
            assert shelf_price(1000, "south") == 1120


        def test_the_visible_suite_passes():
            run = subprocess.run([sys.executable, "-m", "pytest", "-q", "-p", "no:cacheprovider", "tests"], capture_output=True, text=True)
            assert run.returncode == 0, run.stdout[-800:]
        ''')


def solve(repo):
    for rel in ["shop/pricing/tax.py", *USERS]:
        path = repo / rel
        path.write_text(re.sub(r"\bcalc_tax\b", "compute_tax", path.read_text()))
