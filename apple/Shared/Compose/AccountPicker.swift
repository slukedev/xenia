import XeniaCore
import SwiftUI

/// Which account something starts from, when there's more than one that can.
struct AccountPicker: View {
    let accounts: [AccountInfo]
    @Binding var selection: AccountId?

    var body: some View {
        Picker(AccountsCopy.from, selection: $selection) {
            ForEach(accounts, id: \.id) { account in
                Label {
                    Text(account.displayTitle)
                } icon: {
                    Image(systemName: account.symbolName)
                }
                .tag(AccountId?.some(account.id))
            }
        }
        .pickerStyle(.menu)
    }
}

/// What a directory search is for: the words and the account searched.
struct DirectoryQuery: Equatable {
    let query: String
    let account: AccountId?
}
