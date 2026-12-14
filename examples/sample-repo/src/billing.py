def charge(amount: float, currency: str = "USD") -> str:
    if amount <= 0:
        raise ValueError("amount must be positive")
    return f"charged {amount} {currency}"


def refund(txn_id: str) -> bool:
    return bool(txn_id)
