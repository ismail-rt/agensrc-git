import Foundation
import SwiftUI

public protocol Greeter: AnyObject {
    func greet(name: String) async throws -> String
    var title: String { get }
}

@MainActor
public final class Service<T: Codable>: Greeter, Equatable {
    public let id: Int
    @Published public var count: Int = 0
    public init(id: Int) { self.id = id }
    public func fetch(user: String, limit: Int = 10) -> [String] { [] }
    public func save(_ value: Int) throws {}
    public func lookup(id: Int) -> String? { nil }
    public func compute(x: Int) -> Int { x }
    private func hidden() {}
    public static func make(_ x: Int) -> Service<Int>? { nil }
}

extension Service: CustomStringConvertible {
    public var description: String { "" }
}

public struct Point {
    public var x: Int
    public init(x: Int) { self.x = x }
}

public enum Kind: String { case a, b }
public actor Counter { public func bump() {} }
public typealias Handler = (Int) -> Void
public func renamedLater(value: Int) -> Int { value }
public func removedLater() {}

struct ContentView: View {
    var body: some View { Text("x") }
}

#if os(iOS)
public func iosOnly() {}
#endif
