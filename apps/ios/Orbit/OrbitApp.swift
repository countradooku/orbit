import OrbitCore
import SwiftUI

@main
struct OrbitApp: App {
    @State private var model: AppModel
    @Environment(\.scenePhase) private var scenePhase

    init() {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Orbit", isDirectory: true)
        let key = Keychain.cacheKey(makeNew: newCacheKey)
        _model = State(initialValue: AppModel(dataDirectory: support, key: key))
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
        }
        .onChange(of: scenePhase) { _, phase in
            // No connection while in the background: nothing polls, and the
            // connection comes back on return.
            switch phase {
            case .background: model.suspend()
            case .active: model.resume()
            default: break
            }
        }
    }
}
