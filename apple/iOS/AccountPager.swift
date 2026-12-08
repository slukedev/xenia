import XeniaCore
import SwiftUI

/// Where the account pages are, followed frame by frame as they scroll. Only the tab bar's pill
/// reads `progress`, so the pages themselves never draw again while a finger moves them.
@Observable
final class PagerState {
    /// Which page shows, fractionally: 1.5 is halfway from the second page to the third.
    var progress: CGFloat = 0
    /// The page nearest the middle, changing only as one passes another.
    var nearest = 0
    /// Pages whose title has scrolled up under the bar.
    var titleHidden: Set<AccountId> = []
}

/// By Account on iPhone: a page per account, side by side, under a floating tab bar. Each page
/// keeps its own place in its list while the others show.
struct AccountPager: View {
    let pager: PagerState
    @Binding var isSearching: Bool

    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var position: AccountId?

    var body: some View {
        let accounts = model.accounts
        ScrollView(.horizontal) {
            // Not lazy: every page stays alive, so each keeps its scroll position.
            HStack(spacing: 0) {
                ForEach(accounts, id: \.id) { account in
                    AccountListPage(account: account, pager: pager)
                        .containerRelativeFrame(.horizontal)
                        .id(account.id)
                }
            }
            .scrollTargetLayout()
        }
        .scrollTargetBehavior(.paging)
        .scrollIndicators(.hidden)
        // Each page's list draws its own soft edge under the bar; the pager's own would be a
        // hard edge with a hairline across the top.
        .scrollEdgeEffectHidden(true, for: .top)
        .scrollPosition(id: $position)
        .onScrollGeometryChange(for: CGFloat.self) { geometry in
            guard geometry.containerSize.width > 0 else { return 0 }
            return (geometry.contentOffset.x + geometry.contentInsets.leading) / geometry.containerSize.width
        } action: { _, progress in
            pager.progress = progress
            let nearest = Int(progress.rounded())
            if pager.nearest != nearest { pager.nearest = nearest }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            AccountTabBar(pager: pager, accounts: accounts, select: select) {
                isSearching = true
            }
        }
        .onChange(of: position) { _, id in
            if let id, model.navigation.page != id { model.navigation.page = id }
        }
        .onChange(of: model.navigation.page, initial: true) { _, page in
            let target = page.flatMap { id in accounts.first { $0.id == id }?.id } ?? accounts.first?.id
            guard position != target else { return }
            if reduceMotion {
                position = target
            } else {
                withAnimation(.smooth(duration: 0.34)) { position = target }
            }
        }
        // Rows' swipes would take the pages' own swipe; their actions stay in the menu.
        .environment(\.allowsRowSwipes, false)
    }

    private func select(_ id: AccountId) {
        model.navigation.page = id
    }
}

/// One account's page: its name and address scrolling with its list.
private struct AccountListPage: View {
    let account: AccountInfo
    let pager: PagerState

    var body: some View {
        ConversationListView(source: .account(account.id)) {
            VStack(alignment: .leading, spacing: Theme.Spacing.m) {
                AccountPageHeader(account: account)
                FilterChips()
            }
        }
        .onScrollGeometryChange(for: Bool.self) { geometry in
            geometry.contentOffset.y + geometry.contentInsets.top > 52
        } action: { _, hidden in
            if hidden {
                pager.titleHidden.insert(account.id)
            } else {
                pager.titleHidden.remove(account.id)
            }
        }
    }
}

/// The bar's title on the account pages: the account's name, once its page's own title has
/// scrolled away.
struct PagerTitle: View {
    let pager: PagerState
    @Environment(AppModel.self) private var model

    var body: some View {
        let account = model.accounts.indices.contains(pager.nearest) ? model.accounts[pager.nearest] : nil
        let shows = account.map { pager.titleHidden.contains($0.id) } ?? false
        Text(account?.displayTitle ?? "")
            .font(.headline)
            .lineLimit(1)
            .opacity(shows ? 1 : 0)
            .animation(Theme.Motion.contentFade, value: shows)
            .accessibilityHidden(!shows)
    }
}

/// The floating glass bar under the account pages: a labeled tab per account with its unread
/// count, the pill under the page that shows, and Search beside it.
private struct AccountTabBar: View {
    let pager: PagerState
    let accounts: [AccountInfo]
    let select: (AccountId) -> Void
    let search: () -> Void

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var width: CGFloat = 0
    @ScaledMetric(relativeTo: .body) private var barHeight: CGFloat = 56

    /// Narrower than this, tabs scroll rather than squeeze below a comfortable target.
    private static let minimumTab: CGFloat = 56

    var body: some View {
        let count = max(accounts.count, 1)
        let fitted = width / CGFloat(count)
        let scrolls = fitted < Self.minimumTab
        let tabWidth = scrolls ? Self.minimumTab : fitted
        let showsLabels = tabWidth >= 64 && !dynamicTypeSize.isAccessibilitySize
        GlassEffectContainer(spacing: Theme.Spacing.m) {
            HStack(spacing: Theme.Spacing.m) {
                // The space is measured on an empty view and the tabs drawn over it: tabs sized
                // from the last measurement would otherwise hold the bar open when it should
                // shrink (a larger text size grows the search button beside it).
                Color.clear
                    .frame(maxWidth: .infinity)
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
                    .overlay {
                        if scrolls {
                            ScrollViewReader { proxy in
                                ScrollView(.horizontal) {
                                    tabs(tabWidth: tabWidth, showsLabels: showsLabels)
                                }
                                .scrollIndicators(.hidden)
                                .onChange(of: pager.nearest) { _, nearest in
                                    guard accounts.indices.contains(nearest) else { return }
                                    withAnimation(Theme.Motion.panel) { proxy.scrollTo(accounts[nearest].id, anchor: .center) }
                                }
                            }
                        } else {
                            tabs(tabWidth: tabWidth, showsLabels: showsLabels)
                        }
                    }
                    .frame(height: barHeight)
                    .padding(Theme.Spacing.xs)
                    .glassEffect(.regular.interactive(), in: .capsule)
                    .accessibilityElement(children: .contain)
                    .accessibilityLabel(Text(AccountsCopy.accounts))

                Button(action: search) {
                    Image(systemName: "magnifyingglass")
                        .font(.title3.weight(.medium))
                        .frame(width: barHeight + Theme.Spacing.s, height: barHeight + Theme.Spacing.s)
                        .contentShape(.circle)
                }
                .buttonStyle(.plain)
                .glassEffect(.regular.interactive(), in: .circle)
                .accessibilityLabel(Text("Search"))
            }
        }
        .padding(.horizontal, Theme.Spacing.l)
        .padding(.bottom, Theme.Spacing.xs)
    }

    private func tabs(tabWidth: CGFloat, showsLabels: Bool) -> some View {
        HStack(spacing: 0) {
            ForEach(Array(accounts.enumerated()), id: \.element.id) { index, account in
                AccountTab(account: account, isSelected: pager.nearest == index, showsLabel: showsLabels) {
                    select(account.id)
                }
                .frame(width: tabWidth)
                .id(account.id)
            }
        }
        .frame(maxHeight: .infinity)
        .background(alignment: .leading) {
            PagerPill(pager: pager, tabWidth: tabWidth, count: accounts.count)
        }
    }
}

/// The selection under the tabs. It follows the pages' scroll position every frame, and between
/// two tabs it stretches toward the one coming, its leading edge catching up as the page lands.
private struct PagerPill: View {
    let pager: PagerState
    let tabWidth: CGFloat
    let count: Int

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let span = PillSpan.span(progress: pager.progress, count: count, stretches: !reduceMotion)
        Capsule()
            .fill(.fill.secondary)
            .frame(width: max(0, (span.upperBound - span.lowerBound) * tabWidth))
            .offset(x: span.lowerBound * tabWidth)
            .accessibilityHidden(true)
    }
}

private struct AccountTab: View {
    let account: AccountInfo
    let isSelected: Bool
    let showsLabel: Bool
    let action: () -> Void

    @Environment(AppModel.self) private var model

    var body: some View {
        let unread = Int(model.accountLists[account.id]?.list.unread.total ?? 0)
        Button(action: action) {
            VStack(spacing: 2) {
                Image(systemName: account.symbolName)
                    .font(.system(size: 19, weight: .semibold))
                    .foregroundStyle(isSelected ? AnyShapeStyle(account.tint) : AnyShapeStyle(.primary))
                    .overlay(alignment: .topTrailing) {
                        if unread > 0 {
                            UnreadBadge(count: unread)
                                .offset(x: 10, y: -7)
                                .transition(.scale(scale: 0.6).combined(with: .opacity))
                        }
                    }
                    .overlay(alignment: .bottomTrailing) {
                        if account.needsSignIn {
                            Image(systemName: "exclamationmark.circle.fill")
                                .font(.system(size: 11, weight: .bold))
                                .foregroundStyle(.orange)
                                .background(.background, in: .circle)
                                .offset(x: 7, y: 4)
                        }
                    }
                if showsLabel {
                    let name = account.listName(among: model.accounts)
                    Text(name)
                        .font(.caption2.weight(isSelected ? .semibold : .medium))
                        .foregroundStyle(isSelected ? AnyShapeStyle(account.tint) : AnyShapeStyle(.primary))
                        .lineLimit(1)
                        .truncationMode(name == account.address ? .middle : .tail)
                        .padding(.horizontal, Theme.Spacing.xs)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .contentShape(.rect)
            .animation(Theme.Motion.flip, value: unread > 0)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text(account.displayTitle))
        .accessibilityValue(Text(unread > 0 ? AccountsCopy.unread(unread) : ""))
        .accessibilityAddTraits(isSelected ? [.isSelected] : [])
        .accessibilityShowsLargeContentViewer {
            Label(account.displayTitle, systemImage: account.symbolName)
        }
    }
}

/// A count in a red capsule, as tab bars badge their items.
struct UnreadBadge: View {
    let count: Int

    var body: some View {
        Text(count > 99 ? "99+" : "\(count)")
            .font(.system(size: 11, weight: .semibold))
            .monospacedDigit()
            .foregroundStyle(.white)
            .padding(.horizontal, 4.5)
            .frame(minWidth: 17, minHeight: 17)
            .background(.red, in: .capsule)
            .fixedSize()
            .accessibilityHidden(true)
    }
}
