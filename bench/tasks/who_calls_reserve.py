"""Code question with a checkable answer: the direct callers of one function."""

from _lib import shop, write

KIND = "question"
SCOPE = ("ANSWER.txt",)
PROMPT = """
Which functions in this repository call `reserve` from shop/inventory/stock.py directly?

Write their fully qualified names to a file named ANSWER.txt in the repository
root, one per line, for example `shop.orders.checkout.place_order`. List only
functions under shop/, not tests. Do not change any other file.
"""

ANSWER = (
    "shop.orders.backorder.retry_backorders",
    "shop.orders.checkout.place_order",
    "shop.orders.returns.restock_exchange",
    "shop.shipping.dispatch.hold_for_pickup",
)


def build(repo):
    shop(repo, seed=53)
    write(repo, "shop/inventory/stock.py", '''
        """Stock levels."""

        _LEVELS = {}


        def set_level(sku, quantity):
            _LEVELS[sku] = quantity


        def reserve(sku, quantity):
            """Take `quantity` of `sku` out of stock, or raise if there is not enough."""
            have = _LEVELS.get(sku, 0)
            if quantity > have:
                raise LookupError(f"only {have} of {sku}")
            _LEVELS[sku] = have - quantity
            return _LEVELS[sku]


        def release(sku, quantity):
            _LEVELS[sku] = _LEVELS.get(sku, 0) + quantity
        ''')
    write(repo, "shop/orders/checkout.py", '''
        from shop.inventory import stock


        def place_order(lines):
            """Reserve every line of an order."""
            return [stock.reserve(sku, quantity) for sku, quantity in lines]


        def cancel_order(lines):
            for sku, quantity in lines:
                stock.release(sku, quantity)
        ''')
    write(repo, "shop/orders/backorder.py", '''
        from shop.inventory.stock import reserve


        def retry_backorders(pending):
            """Try the waiting lines again; return the ones still waiting."""
            waiting = []
            for sku, quantity in pending:
                try:
                    reserve(sku, quantity)
                except LookupError:
                    waiting.append((sku, quantity))
            return waiting
        ''')
    # An aliased import: a text search for "reserve(" does not find this caller.
    write(repo, "shop/orders/returns.py", '''
        from shop.inventory.stock import release
        from shop.inventory.stock import reserve as hold


        def restock_exchange(returned_sku, wanted_sku, quantity):
            """Swap one item for another."""
            release(returned_sku, quantity)
            return hold(wanted_sku, quantity)
        ''')
    write(repo, "shop/shipping/dispatch.py", '''
        import shop.inventory.stock as inventory


        def hold_for_pickup(sku, quantity):
            return inventory.reserve(sku, quantity)


        def describe():
            return "call reserve(sku, quantity) before printing a label"
        ''')
    # Decoys: another function with the same name, and its callers.
    write(repo, "shop/catalog/booking.py", '''
        """Showroom appointments. Unrelated to stock."""

        _SLOTS = set()


        def reserve(slot):
            if slot in _SLOTS:
                raise LookupError(slot)
            _SLOTS.add(slot)


        def book_showroom(slot):
            reserve(slot)
            return slot
        ''')
    write(repo, "shop/inventory/audit.py", '''
        """Stock audit. Reads levels; it never calls reserve()."""

        from shop.inventory import stock


        def shortfall(sku, wanted):
            # reserve(sku, wanted) would raise here, so compare instead
            return max(wanted - stock._LEVELS.get(sku, 0), 0)
        ''')
    write(repo, "tests/test_stock.py", '''
        from shop.inventory import stock


        def test_reserve():
            stock.set_level("mug", 3)
            assert stock.reserve("mug", 2) == 1
        ''')


def hidden(dest):
    write(dest, "test_hidden_answer.py", f'''
        from pathlib import Path

        EXPECTED = {set(ANSWER)!r}


        def test_answer():
            text = Path("ANSWER.txt").read_text()
            names = {{line.strip().strip("`").removesuffix("()") for line in text.splitlines() if line.strip()}}
            assert names == EXPECTED
        ''')


def solve(repo):
    (repo / "ANSWER.txt").write_text("\n".join(ANSWER) + "\n")
