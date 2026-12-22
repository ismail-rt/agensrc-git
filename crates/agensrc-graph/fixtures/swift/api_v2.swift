import Foundation
import SwiftUI

public protocol Greeter: AnyObject {
    func greet(name: String) async throws -> String
    var title: String { get }
    func extra()
}

@MainActor
public final class Service<T: Codable>: Greeter {
    public let id: Int
    @Published public var count: Int = 0
    public init(identifier: Int) { self.id = identifier }
    public func fetch(username: String, limit: Int) -> [String] { [] }
    public func save(_ value: Int) async throws {}
    public func lookup(id: Int) -> String { "" }
    public func compute(x: Int) -> Double { 0 }
    private func hidden() {}
    func make(_ x: Int) -> Service<Int>? { nil }
}

extension Service {
    public var description: String { "" }
}

public struct Point {
    public var x: Int
    public init(x: Double) { self.x = 0 }
}

public enum Kind: String { case a, b }
public actor Counter { public func bump() async {} }
public typealias Handler = (Int) -> Void
public func renamedNow(value: Int) -> Int { value }

struct ContentView: View {
    var body: some View { Text("x") }
}

#if os(iOS)
public func iosOnly() {}
#endif
