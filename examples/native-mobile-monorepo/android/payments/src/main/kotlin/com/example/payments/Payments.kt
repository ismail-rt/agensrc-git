package com.example.payments

data class Receipt(val id: String, val amountCents: Int, val currency: String)

/** Charge [amountCents] in USD. */
fun charge(amountCents: Int): Receipt =
    Receipt(id = "r-$amountCents", amountCents = amountCents, currency = "USD")
