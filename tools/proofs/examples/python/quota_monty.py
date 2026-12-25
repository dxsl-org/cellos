import icontract


@icontract.require(lambda used, delta, cap: 0 <= used <= cap and 0 <= delta and cap <= 1048576)
@icontract.ensure(lambda used, delta, cap, result: used <= result <= cap)
def saturating_quota_add(used: int, delta: int, cap: int) -> int:
    candidate: int = used + delta
    if candidate > cap:
        return cap
    return candidate
