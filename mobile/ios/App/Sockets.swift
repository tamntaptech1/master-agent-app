import Foundation

/// The WebSocket through the relay, on the system's TLS (`URLSessionWebSocketTask`): the app carries no cipher of its own. Rust reads it
/// from its link thread, so each socket is a queue the delegate fills and `read` waits on.
final class Sockets {
    static let shared = Sockets()
    private let lock = NSLock()
    private var open: [UInt64: Socket] = [:]
    private var next: UInt64 = 0

    subscript(id: UInt64) -> Socket? {
        lock.lock(); defer { lock.unlock() }
        return open[id]
    }

    func open(_ url: URL, _ headers: [String: String]) -> WsOpened {
        var request = URLRequest(url: url, timeoutInterval: 10)
        for (name, value) in headers { request.setValue(value, forHTTPHeaderField: name) }
        let socket = Socket(request)
        guard socket.waitForOpen() else {
            let status = socket.status
            socket.end()
            return WsOpened(id: 0, status: status)
        }
        lock.lock(); defer { lock.unlock() }
        next += 1
        open[next] = socket
        return WsOpened(id: next, status: 101)
    }

    func close(_ id: UInt64) {
        lock.lock()
        let socket = open.removeValue(forKey: id)
        lock.unlock()
        socket?.end()
    }
}

final class Socket: NSObject, URLSessionWebSocketDelegate {
    private let changed = NSCondition()
    private var session: URLSession!
    private var task: URLSessionWebSocketTask!
    private var messages: [String] = []
    private var opened = false
    private var over = false
    /// the relay's answer when it refused the upgrade; 0: nobody answered
    private(set) var status: UInt16 = 0

    init(_ request: URLRequest) {
        super.init()
        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = false
        session = URLSession(configuration: configuration, delegate: self, delegateQueue: nil)
        task = session.webSocketTask(with: request)
        // the Mac's messages reach 2 MiB, sealed and in base64 a little more
        task.maximumMessageSize = 8 << 20
        task.resume()
    }

    private func set(_ change: () -> Void) {
        changed.lock()
        change()
        changed.broadcast()
        changed.unlock()
    }

    func waitForOpen() -> Bool {
        changed.lock(); defer { changed.unlock() }
        let until = Date().addingTimeInterval(10)
        while !opened && !over {
            if !changed.wait(until: until) { break }
        }
        return opened && !over
    }

    private func receive() {
        task.receive { [weak self] result in
            guard let self else { return }
            switch result {
            case .success(let message):
                if case .string(let text) = message { self.set { self.messages.append(text) } }
                self.receive()
            case .failure:
                self.set { self.over = true }
            }
        }
    }

    func send(_ text: String) -> Bool {
        changed.lock()
        let gone = over
        changed.unlock()
        if gone { return false }
        task.send(.string(text)) { [weak self] error in
            if error != nil { self?.set { self?.over = true } }
        }
        return true
    }

    /// The next message, waiting at most `ms`; what came before the end is read first.
    func read(_ ms: UInt32) -> WsRead {
        changed.lock(); defer { changed.unlock() }
        let until = Date().addingTimeInterval(Double(ms) / 1000)
        while messages.isEmpty && !over {
            if !changed.wait(until: until) { return .idle }
        }
        return messages.isEmpty ? .closed : .text(text: messages.removeFirst())
    }

    func end() {
        task.cancel(with: .normalClosure, reason: nil)
        // lets go of the delegate
        session.finishTasksAndInvalidate()
        set { over = true }
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didOpenWithProtocol protocol: String?) {
        set { opened = true }
        receive()
    }

    func urlSession(_ session: URLSession, webSocketTask: URLSessionWebSocketTask, didCloseWith closeCode: URLSessionWebSocketTask.CloseCode, reason: Data?) {
        set { over = true }
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        set {
            status = UInt16(clamping: (task.response as? HTTPURLResponse)?.statusCode ?? 0)
            over = true
        }
    }
}
