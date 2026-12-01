import XeniaCore
import SwiftUI

/// The From line's account: its own photo and name, and the others in a popover to choose from.
struct FromChooser: View {
    let accounts: [AccountInfo]
    let selection: AccountId?
    let choose: (AccountId) -> Void

    @State private var isChoosing = false

    var body: some View {
        let current = accounts.first { $0.id == selection }
        Button { isChoosing = true } label: {
            HStack(spacing: Theme.Spacing.s - 2) {
                if let current {
                    AccountPhoto(account: current, size: 20)
                    Text(current.displayTitle)
                        .lineLimit(1)
                }
                Image(systemName: "chevron.up.chevron.down")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(.secondary)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(AccountsCopy.from))
        .accessibilityValue(Text(current?.displayTitle ?? ""))
        .popover(isPresented: $isChoosing, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(accounts, id: \.id) { account in
                    Button {
                        isChoosing = false
                        choose(account.id)
                    } label: {
                        row(account, isSelected: account.id == selection)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.vertical, Theme.Spacing.xs)
            .frame(minWidth: 240)
            .presentationCompactAdaptation(.popover)
        }
    }

    private func row(_ account: AccountInfo, isSelected: Bool) -> some View {
        HStack(spacing: Theme.Spacing.m) {
            AccountPhoto(account: account, size: 28)
            VStack(alignment: .leading, spacing: 1) {
                Text(account.displayTitle)
                    .lineLimit(1)
                if let address = account.address, address != account.displayTitle {
                    Text(address)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: Theme.Spacing.m)
            Image(systemName: "checkmark")
                .font(.body.weight(.semibold))
                .foregroundStyle(.tint)
                .opacity(isSelected ? 1 : 0)
                .accessibilityHidden(true)
        }
        .padding(.horizontal, Theme.Spacing.m)
        .padding(.vertical, Theme.Spacing.s)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// An account's own profile photo, or its initials.
private struct AccountPhoto: View {
    let account: AccountInfo
    let size: CGFloat

    var body: some View {
        AvatarView(name: account.displayName ?? account.displayTitle, seed: account.address ?? account.id,
                   url: account.avatarUrl, size: size, account: account.id)
            .accessibilityHidden(true)
    }
}
