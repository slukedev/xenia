import XeniaCore
import SwiftUI

/// Chooses between launch, sign-in and the app, and keeps the core told whether Xenia is in
/// front.
struct RootView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var horizontalSizeClass
    #endif

    var body: some View {
        ZStack {
            switch model.phase {
            case .launching:
                LaunchView(isSigningInFromCloud: model.isSigningInFromCloud)
                    .transition(.opacity)
            case .signedOut where model.isSigningInFromCloud:
                LaunchView(isSigningInFromCloud: true)
                    .transition(.opacity)
            case .signedOut(let reason):
                SignInView(endedReason: reason)
                    .transition(.opacity)
            case .signedIn:
                #if os(macOS)
                MacRootView()
                    .matrixLinks(model.links)
                    .transition(.opacity)
                #else
                Group {
                    // An iPad at full width (or most of it) shows the list beside the
                    // conversation; a narrow window, as on iPhone, stacks them.
                    if PadRootView.isPad && horizontalSizeClass == .regular {
                        PadRootView()
                    } else {
                        PhoneRootView()
                    }
                }
                .matrixLinks(model.links)
                .transition(.opacity)
                #endif
            }
        }
        .animation(Theme.Motion.contentFade, value: model.phase)
        // Initially too: a scene connected in the background never changes phase to get there.
        .onChange(of: scenePhase, initial: true) { old, phase in
            if phase != old || phase != .inactive { model.setScenePhase(phase) }
        }
        #if os(iOS)
        .onAppear { AppLock.shared.start() }
        #endif
    }
}
