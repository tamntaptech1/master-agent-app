import Network
import RustCanvasPluginKit
import StoreKit
import UIKit

/// Swift half of the app's `remote` plugin (src/remote.rs): the subscription that opens the relay (StoreKit 2) and the news that the phone
/// changed networks. Nothing of a purchase is stored here: the App Store is asked each time.
final class RemotePlugin: RustCanvasPlugin {
    static let product = "remote.monthly"
    let ns = "remote"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?
    private var updates: Task<Void, Never>?
    private let monitor = NWPathMonitor()
    private var path: String?

    func start(_ ctx: RustCanvasContext) {
        self.ctx = ctx
        #if DEBUG
        // unit tests: the app that hosts them must not reach the App Store before their stand-in is in place, or the process stays with the real one
        if ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil { return }
        #endif
        // renewals, refunds and purchases made elsewhere
        updates = Task { [weak self] in
            for await update in Transaction.updates {
                if case .verified(let transaction) = update { await transaction.finish() }
                await self?.report()
            }
        }
        monitor.pathUpdateHandler = { [weak self] now in
            let next = "\(now.status) \(now.availableInterfaces.map(\.name))"
            DispatchQueue.main.async {
                guard let self else { return }
                if self.path != nil && self.path != next { self.ctx?.emit("path") }
                self.path = next
            }
        }
        monitor.start(queue: .global(qos: .utility))
    }

    func call(_ call: RustCanvasCall) {
        switch call.op {
        case "status":
            #if DEBUG
            if ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil { return }
            #endif
            Task { await report() }
        case "buy":
            Task { await buy() }
        case "restore":
            Task {
                do { try await AppStore.sync() } catch StoreKitError.userCancelled { return } catch { await say("The App Store did not answer. Try again.") }
                await report()
            }
        case "manage":
            Task { @MainActor in
                guard let scene = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene }).first else { return }
                try? await AppStore.showManageSubscriptions(in: scene)
                await report()
            }
        default:
            ctx?.fail(call.token, "unknown op '\(call.op)'")
        }
    }

    @MainActor private func say(_ why: String) {
        ctx?.emit("failed", ["why": why])
    }

    private func buy() async {
        guard let product = try? await Product.products(for: [Self.product]).first else { return await say("The App Store did not answer. Try again.") }
        do {
            switch try await product.purchase() {
            case .success(let signed):
                guard case .verified(let transaction) = signed else { return await say("The purchase could not be checked.") }
                await transaction.finish()
                await report(bought: signed)
            case .pending:
                await say("Waiting for approval. Remote access starts when it is given.")
            case .userCancelled:
                break
            @unknown default:
                break
            }
        } catch {
            await say("The purchase did not go through.")
        }
    }

    /// `bought`: what was just paid for, which the list of entitlements may not have yet.
    private func report(bought: VerificationResult<Transaction>? = nil) async {
        var state = await Self.state()
        if state["active"] as? Bool != true, case .verified(let transaction) = bought {
            state.merge(Self.running(transaction, bought?.jwsRepresentation ?? "")) { _, new in new }
            state["trial"] = false
        }
        let now = state
        await MainActor.run { self.ctx?.emit("state", now) }
    }

    private static func running(_ transaction: Transaction, _ jws: String) -> [String: Any] {
        ["active": true, "jws": jws, "renews": true, "until": UInt64(max(0, (transaction.expirationDate?.timeIntervalSince1970 ?? 0) * 1000))]
    }

    /// What is for sale and what this Apple ID has, as src/remote.rs reads it.
    static func state() async -> [String: Any] {
        var state: [String: Any] = ["price": "", "trial": false, "active": false, "until": 0, "renews": false, "jws": ""]
        let product = try? await Product.products(for: [product]).first
        if let product, let subscription = product.subscription {
            state["price"] = product.displayPrice
            let eligible = await subscription.isEligibleForIntroOffer
            state["trial"] = eligible && subscription.introductoryOffer?.paymentMode == .freeTrial
        }
        for await entitlement in Transaction.currentEntitlements {
            guard case .verified(let transaction) = entitlement, transaction.productID == Self.product, transaction.revocationDate == nil else { continue }
            state.merge(running(transaction, entitlement.jwsRepresentation)) { _, new in new }
        }
        if let statuses = try? await product?.subscription?.status {
            for status in statuses {
                if case .verified(let renewal) = status.renewalInfo, renewal.currentProductID == Self.product { state["renews"] = renewal.willAutoRenew }
            }
        }
        return state
    }
}
