import XeniaCore
import SwiftUI

/// Chooses between launch, the welcome screen and the app, and keeps the core told whether
/// Xenia is in front.
struct RootView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ZStack {
            switch model.phase {
            case .launching:
                LaunchView(isSigningInFromCloud: model.isSigningInFromCloud)
                    .transition(.opacity)
            case .welcome where model.isSigningInFromCloud:
                LaunchView(isSigningInFromCloud: true)
                    .transition(.opacity)
            case .welcome:
                WelcomeView()
                    .appLinks(model.links)
                    .transition(.opacity)
            case .ready:
                #if os(macOS)
                MacRootView()
                    .appLinks(model.links)
                    .transition(.opacity)
                #else
                PhoneRootView()
                    .appLinks(model.links)
                    .transition(.opacity)
                #endif
            }
        }
        .animation(Theme.Motion.contentFade, value: model.phase)
        // Initially too: a scene connected in the background never changes phase to get there.
        .onChange(of: scenePhase, initial: true) { old, phase in
            if phase != old || phase != .inactive { model.setScenePhase(phase) }
            #if os(iOS)
            if phase == .active { Task { await AppGroup.markDeviceUnlocked() } }
            #endif
        }
        #if os(iOS)
        .onAppear { AppLock.shared.start() }
        #endif
    }
}
