import XeniaCore
import SwiftUI

/// The category buttons over the merged list, full width as Mail's: the chosen one filled with
/// its color and named, the others just their symbol.
struct CategoryBar: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .body) private var height: CGFloat = 36
    @ScaledMetric(relativeTo: .body) private var iconWidth: CGFloat = 54
    @State private var width: CGFloat = 0

    var body: some View {
        let categories = model.organize.categories
        let selected = model.navigation.category
        // Too many for the width: they scroll instead of squeezing.
        let fits = width == 0 || CGFloat(categories.count + 1) * (iconWidth + Theme.Spacing.s) + iconWidth * 2 <= width
        Group {
            if fits {
                buttons(categories, selected: selected, fill: true)
            } else {
                ScrollView(.horizontal) {
                    buttons(categories, selected: selected, fill: false)
                }
                .scrollIndicators(.hidden)
                .scrollClipDisabled()
            }
        }
        .frame(maxWidth: .infinity)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .animation(reduceMotion ? nil : .snappy(duration: 0.28), value: selected)
        #if os(iOS)
        .sensoryFeedback(.selection, trigger: selected)
        #endif
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(AccountsCopy.categories))
    }

    private func buttons(_ categories: [XeniaCore.Category], selected: String?, fill: Bool) -> some View {
        HStack(spacing: Theme.Spacing.s) {
            button(id: nil, title: AccountsCopy.all, symbol: "square.grid.2x2.fill", tint: .accentColor, isSelected: selected == nil, fill: fill)
            ForEach(categories, id: \.id) { category in
                button(id: category.id, title: category.name, symbol: category.symbolName, tint: category.tint,
                       isSelected: selected == category.id, fill: fill)
            }
        }
    }

    private func button(id: String?, title: String, symbol: String, tint: Color, isSelected: Bool, fill: Bool) -> some View {
        Button {
            model.navigation.category = id
        } label: {
            HStack(spacing: Theme.Spacing.xs + 2) {
                Image(systemName: symbol)
                    .imageScale(.medium)
                if isSelected {
                    Text(title)
                        .lineLimit(1)
                        .transition(.opacity)
                }
            }
            .font(.body.weight(.semibold))
            .foregroundStyle(isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(tint))
            .padding(.horizontal, isSelected ? Theme.Spacing.l : 0)
            .frame(width: isSelected ? nil : iconWidth, height: height)
            .frame(maxWidth: isSelected && fill ? .infinity : nil)
            .background {
                Capsule().fill(isSelected ? AnyShapeStyle(tint.gradient) : AnyShapeStyle(.fill.tertiary))
            }
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(title))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}

/// Where the account tab bar's pill sits while the pages scroll.
nonisolated enum PillSpan {
    /// The pill's edges, in tabs. Moving right, the trailing edge leads (eased out) and the
    /// leading edge follows (eased in), so it stretches up to half a tab mid-swipe; moving left,
    /// the same curves swap roles. Settled, it covers exactly one tab; past either end (a page's
    /// rubber band) it stays on the end tab.
    static func span(progress: CGFloat, count: Int, stretches: Bool) -> ClosedRange<CGFloat> {
        let last = CGFloat(max(count - 1, 0))
        let clamped = min(max(progress, 0), last)
        guard stretches else { return clamped...(clamped + 1) }
        let base = clamped.rounded(.down)
        let t = clamped - base
        let leading = base + t * t
        let trailing = base + 1 + (1 - (1 - t) * (1 - t))
        return leading...trailing
    }
}

/// The filter in effect, under the title, each part removable on its own.
struct FilterChips: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        let query = model.query
        if query.filter != .all || query.kind != nil {
            HStack(spacing: Theme.Spacing.s) {
                if query.filter != .all {
                    chip(AccountsCopy.filterName(query.filter), symbol: FilterMenu.symbol(query.filter)) {
                        model.setQuery(filter: .all)
                    }
                }
                if let kind = query.kind {
                    chip(AccountsCopy.kindName(kind), symbol: FilterMenu.symbol(kind)) {
                        model.setQuery(kind: .some(nil))
                    }
                }
                Spacer(minLength: 0)
            }
            .transition(.opacity)
        }
    }

    private func chip(_ title: String, symbol: String, remove: @escaping () -> Void) -> some View {
        Button(action: remove) {
            HStack(spacing: Theme.Spacing.xs) {
                Image(systemName: symbol)
                    .imageScale(.small)
                Text(title)
                Image(systemName: "xmark")
                    .font(.caption2.weight(.bold))
                    .foregroundStyle(.tint.opacity(0.7))
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(.tint)
            .padding(.horizontal, Theme.Spacing.m)
            .padding(.vertical, Theme.Spacing.xs + 1)
            .background(.tint.opacity(0.14), in: .capsule)
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(title))
        .accessibilityHint(Text(AccountsCopy.clearFilter))
    }
}

/// On an account's page: its name, large, and its address under it.
struct AccountPageHeader: View {
    let account: AccountInfo

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.xxs) {
            Text(account.displayTitle)
                .font(.largeTitle.bold())
                .lineLimit(2)
                .accessibilityAddTraits(.isHeader)
            if let address = account.address, address != account.displayTitle {
                Text(address)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, Theme.Spacing.xs)
        .accessibilityElement(children: .combine)
    }
}

/// On a list with an account that needs signing in again: which one, why, and Sign In Again.
struct SignedOutBanner: View {
    let account: AccountInfo

    @Environment(AppModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let card = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: Theme.Spacing.s))
            : AnyLayout(HStackLayout(alignment: .top, spacing: Theme.Spacing.m))
        card {
            SettingsIconTile(systemImage: account.symbolName, color: account.tint, baseSide: 32)
            VStack(alignment: .leading, spacing: Theme.Spacing.xs) {
                Text(AccountsCopy.signedOutTitle(model.hasSeveralAccounts ? account.displayTitle : nil))
                    .font(.subheadline.weight(.semibold))
                Text(AccountsCopy.signedOutMessage(account.signOutReason))
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    #if os(macOS)
                    .lineLimit(4)
                    #endif
                Button(AccountsCopy.signInAgain) { model.navigation.sheet = .signInAgain(account.id) }
                    #if os(macOS)
                    .buttonStyle(.bordered)
                    .buttonBorderShape(.roundedRectangle)
                    #else
                    .buttonStyle(.borderedProminent)
                    #endif
                    .controlSize(.small)
                    .padding(.top, Theme.Spacing.xxs)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(Theme.Spacing.m)
        .background(.fill.quinary, in: .rect(cornerRadius: 16, style: .continuous))
        .accessibilityElement(children: .contain)
    }
}

/// New Message, and in a menu New Group and Browse Rooms, for the accounts that can.
struct ComposeMenu: View {
    /// The page's account; nil asks in the sheet when there are several.
    let account: AccountId?
    @Environment(AppModel.self) private var model

    var body: some View {
        let accounts = account.flatMap { model.account($0) }.map { [$0] } ?? model.signedInAccounts
        let groups = accounts.contains { $0.capabilities.groups }
        let directory = accounts.contains { $0.capabilities.publicDirectory }
        if groups || directory {
            Menu {
                Button("New Message", systemImage: "square.and.pencil") { model.navigation.sheet = .newMessage(account) }
                if groups {
                    Button("New Group", systemImage: "person.3") { model.navigation.sheet = .newGroup(account) }
                }
                if directory {
                    Button("Browse Rooms", systemImage: "globe") { model.navigation.sheet = .browseRooms(account) }
                }
            } label: {
                Label("New", systemImage: "square.and.pencil")
            } primaryAction: {
                model.navigation.sheet = .newMessage(account)
            }
            .disabled(accounts.isEmpty)
        } else {
            Button("New Message", systemImage: "square.and.pencil") { model.navigation.sheet = .newMessage(account) }
                .disabled(accounts.isEmpty)
        }
    }
}

