package com.example.payments

import kotlin.test.Test
import kotlin.test.assertEquals

class PaymentsTest {
    @Test
    fun chargeProducesAReceipt() {
        assertEquals(Receipt("r-250", 250, "USD"), charge(250))
    }

    @Test
    fun checkoutCharges1000() {
        assertEquals(1000, checkout().amountCents)
    }
}
