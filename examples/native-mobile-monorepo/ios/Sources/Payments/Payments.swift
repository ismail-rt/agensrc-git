import Foundation

public struct Receipt: Codable, Equatable {
    public let id: String
    public let amountCents: Int
    public let currency: String

    public init(id: String, amountCents: Int, currency: String) {
        self.id = id
        self.amountCents = amountCents
        self.currency = currency
    }
}

/// Charge `amountCents` in USD.
public func charge(amountCents: Int) -> Receipt {
    Receipt(id: "r-\(amountCents)", amountCents: amountCents, currency: "USD")
}
