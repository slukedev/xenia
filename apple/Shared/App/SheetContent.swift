import XeniaCore
import SwiftUI

/// The sheets any screen can open.
struct SheetContent: View {
    let sheet: Navigation.Sheet
    @Environment(AppModel.self) private var model

    var body: some View {
        content
            .environment(\.accountID, sheet.accountID)
            // With a sheet up, a verification shows over it (a window shows one sheet at a time).
            .verificationSheet(isHost: model.verification?.fromSettings != true || isPhone)
    }

    private var isPhone: Bool {
        #if os(iOS)
        true
        #else
        false
        #endif
    }

    @ViewBuilder
    private var content: some View {
        switch sheet {
        case .newMessage(let account):
            NewMessageView(compose: NewMessageModel(model: model, from: account, startsAsGroup: false))
        case .newGroup(let account):
            NewMessageView(compose: NewMessageModel(model: model, from: account, startsAsGroup: true))
        case .browseRooms(let account):
            BrowseRoomsView(account: account)
        case .settings:
            SettingsView()
        case .addPeople(let ref):
            NewConversationView(mode: .invite(ref), account: ref.accountId)
        case .addAccount:
            AddAccountSheet()
        case .signInAgain(let id):
            SignInAgainView(accountID: id)
        case .createXMPPAccount(let prefill):
            CreateAccountSheet(prefill: prefill)
        case .encryptionDevices(let ref):
            DevicesSheet(ref: ref)
        }
    }
}
