import AppIntents
import XeniaCore
import SwiftUI

@main
enum XeniaMain {
    /// Hosting the unit tests, the app runs empty: Xenia itself would open the real accounts,
    /// stores and Keychain, sync, and ask for notifications behind them.
    static func main() {
        if AppEnvironment.isHostingTests { TestHost.main() } else { XeniaApp.main() }
    }
}

private struct TestHost: App {
    #if os(iOS)
    /// Without a model it only routes Siri's intents, which the tests reach through it.
    @UIApplicationDelegateAdaptor private var appDelegate: XeniaAppDelegate
    #endif

    var body: some Scene {
        #if os(macOS)
        Settings { EmptyView() }
        #else
        WindowGroup { EmptyView() }
        #endif
    }
}

struct XeniaApp: App {
    static let mainWindowID = "main"

    @State private var model: AppModel
    #if os(iOS)
    @UIApplicationDelegateAdaptor private var appDelegate: XeniaAppDelegate
    #else
    @NSApplicationDelegateAdaptor private var appDelegate: XeniaAppDelegate
    #endif

    init() {
        Self.raiseOpenFileLimit()
        setLogSink(sink: CoreLog())
        let model = AppModel()
        _model = State(initialValue: model)
        // Shortcuts, Siri and Spotlight act through the same model as the windows.
        AppDependencyManager.shared.add(dependency: model)
        XeniaAppDelegate.model = model
    }

    /// Apps start allowed 256 open files. Every account's databases, their journals and the
    /// connections add up, and past the limit system frameworks fail to load what they need.
    private static func raiseOpenFileLimit() {
        var limit = rlimit()
        guard getrlimit(RLIMIT_NOFILE, &limit) == 0, limit.rlim_cur < 4096 else { return }
        limit.rlim_cur = min(4096, limit.rlim_max)
        setrlimit(RLIMIT_NOFILE, &limit)
    }

    var body: some Scene {
        #if os(macOS)
        WindowGroup(id: Self.mainWindowID) {
            MainWindow(model: model)
                // A link, a Handoff or a Spotlight result opens in the window that's there, not
                // a new one.
                .handlesExternalEvents(preferring: ["*"], allowing: ["*"])
        }
        .handlesExternalEvents(matching: ["*"])
        .defaultSize(width: 1080, height: 720)
        .windowToolbarStyle(.unified)
        .commands {
            // Includes Edit's Find, Spelling and Grammar, Substitutions, Transformations and Speech.
            XeniaCommands(model: model)
        }

        Settings {
            MacSettingsView()
                .environment(model)
        }
        #else
        WindowGroup {
            MainWindow(model: model)
        }
        #endif
    }
}

private struct MainWindow: View {
    let model: AppModel
    #if os(macOS)
    @Environment(\.openWindow) private var openWindow
    #endif

    var body: some View {
        RootView()
            .environment(model)
            .task { await model.start() }
            .continuesConversations(model)
            #if os(macOS)
            .onAppear {
                model.openMainWindow = { [openWindow] in openWindow(id: XeniaApp.mainWindowID) }
            }
            #endif
    }
}
