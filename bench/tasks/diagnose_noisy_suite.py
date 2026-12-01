"""Diagnosis from long command output: one real failure in a large verbose run."""

from _lib import replace, shop, write

KIND = "diagnose"
SCOPE = ("shop/",)
PROMPT = """
Run the whole test suite with `python -m pytest -v`. Something in it fails.
Find the cause and fix the code under shop/. Do not change the tests.
"""

BUGGY = "    if weight_grams > band_limit:\n            continue"
FIXED = "    if weight_grams >= band_limit:\n            continue"


def build(repo):
    # More modules than the other tasks: the point is the size of the test run.
    shop(repo, seed=37, modules_per_package=14)
    write(repo, "shop/shipping/rates.py", '''
        """Shipping price by weight band."""

        # (upper limit in grams, exclusive; price in cents)
        BANDS = ((500, 399), (2000, 699), (10000, 1299))
        OVERSIZE = 2499


        def rate_for(weight_grams):
            """Price for a parcel. A parcel exactly on a limit belongs to the next band."""
            if weight_grams <= 0:
                raise ValueError("weight must be positive")
            for band_limit, price in BANDS:
                if weight_grams > band_limit:
                    continue
                return price
            return OVERSIZE
        ''')
    write(repo, "tests/test_shipping_rates.py", '''
        from shop.shipping.rates import rate_for


        def test_light_parcel():
            assert rate_for(120) == 399


        def test_parcel_on_a_band_limit_moves_up():
            assert rate_for(500) == 699


        def test_oversize():
            assert rate_for(25000) == 2499
        ''')


def hidden(dest):
    write(dest, "test_hidden_rates.py", '''
        import pytest

        from shop.shipping.rates import rate_for


        @pytest.mark.parametrize(
            "grams, cents",
            [(1, 399), (499, 399), (500, 699), (1999, 699), (2000, 1299), (9999, 1299), (10000, 2499), (40000, 2499)],
        )
        def test_bands(grams, cents):
            assert rate_for(grams) == cents


        def test_zero_weight_still_raises():
            with pytest.raises(ValueError):
                rate_for(0)
        ''')


def solve(repo):
    replace(repo, "shop/shipping/rates.py", "if weight_grams > band_limit:", "if weight_grams >= band_limit:")
