import XCTest
@testable import Payments

final class PaymentsTests: XCTestCase {
    func testChargeProducesAReceipt() {
        XCTAssertEqual(charge(amountCents: 250), Receipt(id: "r-250", amountCents: 250, currency: "USD"))
    }

    func testCheckoutCharges1000() {
        XCTAssertEqual(checkout().amountCents, 1000)
    }
}
