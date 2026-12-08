import XeniaCore
import SwiftUI

extension AppModel {
    /// By Account with more than one account: a page per account in place of the sidebar.
    var pagesAccounts: Bool { organize.mode == .byAccount && hasSeveralAccounts }
}

/// The list column's conversations: the chosen list, or By Account's pages.
struct MacListContent: View {
    let source: ListSource
    let isArchive: Bool

    @Environment(AppModel.self) private var model
    /// Follows the setting once the sidebar has finished moving: a list taken away while the
    /// columns animate is torn down mid live resize, which AppKit doesn't survive.
    @State private var showsPages: Bool?

    var body: some View {
        ZStack {
            if (showsPages ?? model.pagesAccounts) && !isArchive {
                MacAccountPager()
                    .transition(.opacity)
            } else {
                ConversationListView(source: source, isArchive: isArchive)
                    .transition(.opacity)
            }
        }
        .task(id: model.pagesAccounts) {
            let pages = model.pagesAccounts
            guard let shown = showsPages else { return showsPages = pages }
            guard shown != pages else { return }
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            withAnimation(Theme.Motion.contentFade) { showsPages = pages }
        }
    }
}

/// By Account on the Mac: every account's conversations on its own page, swiped between with two
/// fingers as on iPhone, under a floating bar with a tab per account.
private struct MacAccountPager: View {
    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.openURL) private var openURL
    @State private var state = MacPagerState()

    var body: some View {
        AccountPages(
            model: model, state: state, ids: model.accounts.map(\.id), page: model.navigation.page,
            reduceMotion: reduceMotion, openURL: openURL
        )
        // The lists scroll under the toolbar as the column's own list does; each page's hosting
        // view keeps its rows clear of it.
        .ignoresSafeArea(.container, edges: .vertical)
    }
}

private struct AccountPages: NSViewRepresentable {
    let model: AppModel
    let state: MacPagerState
    let ids: [AccountId]
    let page: AccountId?
    let reduceMotion: Bool
    let openURL: OpenURLAction

    func makeNSView(context: Context) -> AccountPagesView {
        let coordinator = context.coordinator
        let bar = MacAccountTabBar(state: state) { index, animated in
            coordinator.view?.select(index, animated: animated)
        }
        let view = AccountPagesView(state: state, bar: AnyView(bar.environment(model))) { [model, openURL] id in
            AnyView(MacAccountPage(id: id).environment(model).environment(\.openURL, openURL))
        }
        view.commit = { [model] id in model.navigation.showPage(id) }
        coordinator.view = view
        return view
    }

    func updateNSView(_ view: AccountPagesView, context: Context) {
        view.reduceMotion = reduceMotion
        view.update(ids: ids, page: page)
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    final class Coordinator {
        weak var view: AccountPagesView?
    }
}

/// One account's conversations, clear of the tab bar floating over its end.
private struct MacAccountPage: View {
    let id: AccountId

    var body: some View {
        ConversationListView(source: .account(id))
            .safeAreaInset(edge: .bottom, spacing: 0) { Color.clear.frame(height: AccountPagesView.barSpace) }
            .scrollEdgeEffectStyle(.soft, for: .vertical)
            // A sideways swipe turns the page; the rows' actions stay in their menus.
            .environment(\.allowsRowSwipes, false)
    }
}

// MARK: - Tab bar

/// The floating bar under the pages: a tab per account, as wide as its name needs, with its
/// unread count, and the pill under the page that shows, stretching toward the next as a swipe
/// moves. AppKit draws the glass behind it.
private struct MacAccountTabBar: View {
    let state: MacPagerState
    /// The tab's place, and whether to slide there (a click) or change at once (the keyboard).
    let select: (Int, Bool) -> Void

    @Environment(AppModel.self) private var model

    /// Narrower than this, tabs scroll rather than squeeze.
    private static let minimumTab: CGFloat = 40
    private static let inset: CGFloat = 4

    var body: some View {
        let accounts = model.accounts
        let parts = accounts.map { parts($0, among: accounts) }
        let ideal = parts.map { $0.chrome + $0.name }
        GeometryReader { proxy in
            let available = proxy.size.width - Self.inset * 2
            let scrolls = Self.minimumTab * CGFloat(accounts.count) > available
            let widths = scrolls
                ? accounts.map { _ in Self.minimumTab }
                : TabWidths.fit(ideal, into: available, minimum: Self.minimumTab)
            Group {
                if scrolls {
                    ScrollViewReader { reader in
                        ScrollView(.horizontal) {
                            tabs(accounts, widths: widths, parts: parts)
                        }
                        .scrollIndicators(.never)
                        .onChange(of: state.nearest) { _, nearest in
                            guard accounts.indices.contains(nearest) else { return }
                            withAnimation(Theme.Motion.panel) { reader.scrollTo(accounts[nearest].id, anchor: .center) }
                        }
                    }
                } else {
                    tabs(accounts, widths: widths, parts: parts)
                }
            }
            .padding(Self.inset)
        }
        .focusable(interactions: .activate)
        .onKeyPress(.leftArrow) { step(-1) }
        .onKeyPress(.rightArrow) { step(1) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(AccountsCopy.accounts))
    }

    private func tabs(_ accounts: [AccountInfo], widths: [CGFloat], parts: [(chrome: CGFloat, name: CGFloat)]) -> some View {
        HStack(spacing: 0) {
            ForEach(Array(accounts.enumerated()), id: \.element.id) { index, account in
                MacAccountTab(
                    account: account, isSelected: state.nearest == index,
                    showsLabel: Self.showsName(width: widths[index], chrome: parts[index].chrome, name: parts[index].name)
                ) {
                    select(index, true)
                }
                .frame(width: widths[index])
                .id(account.id)
            }
        }
        .frame(maxHeight: .infinity)
        .background(alignment: .leading) {
            MacPagerPill(state: state, widths: widths)
        }
    }

    /// What a tab needs around its name (symbol, count, padding), and for the name itself.
    private func parts(_ account: AccountInfo, among accounts: [AccountInfo]) -> (chrome: CGFloat, name: CGFloat) {
        let name = account.listName(among: accounts) as NSString
        let text = ceil(name.size(withAttributes: [.font: MacAccountTab.nameFont]).width)
        let unread = Int(model.accountLists[account.id]?.list.unread.total ?? 0)
        let badge = unread > 0 ? MacUnreadBadge.width(unread) + MacAccountTab.spacing : 0
        return (MacAccountTab.iconWidth + MacAccountTab.spacing + badge + Theme.Spacing.s * 2, text)
    }

    /// A name shows whole, or cut short with room for a few letters; with less, the tab is its
    /// symbol and count, the name in its tooltip, rather than a lone "…".
    private static func showsName(width: CGFloat, chrome: CGFloat, name: CGFloat) -> Bool {
        width - chrome >= min(name, 32)
    }

    private func step(_ offset: Int) -> KeyPress.Result {
        guard let next = PagerPhysics.neighbor(of: state.nearest, by: offset, count: model.accounts.count) else { return .ignored }
        select(next, false)
        return .handled
    }
}

/// Follows the pages every frame; between two tabs it stretches toward the one coming.
private struct MacPagerPill: View {
    let state: MacPagerState
    let widths: [CGFloat]

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        let span = PillSpan.span(progress: state.progress, count: widths.count, stretches: !reduceMotion)
        let leading = TabWidths.offset(span.lowerBound, widths: widths)
        let trailing = TabWidths.offset(span.upperBound, widths: widths)
        Capsule()
            .fill(.fill.secondary)
            .frame(width: max(0, trailing - leading))
            .offset(x: leading)
            .accessibilityHidden(true)
    }
}

private struct MacAccountTab: View {
    static let nameFont = NSFont.systemFont(ofSize: 12, weight: .medium)
    static let iconWidth: CGFloat = 16
    static let spacing: CGFloat = 5

    let account: AccountInfo
    let isSelected: Bool
    let showsLabel: Bool
    let action: () -> Void

    @Environment(AppModel.self) private var model
    @State private var hovering = false

    var body: some View {
        let unread = Int(model.accountLists[account.id]?.list.unread.total ?? 0)
        Button(action: action) {
            HStack(spacing: Self.spacing) {
                icon(badge: showsLabel ? 0 : unread)
                    .frame(width: Self.iconWidth)
                if showsLabel {
                    let name = account.listName(among: model.accounts)
                    Text(name)
                        .font(Font(Self.nameFont))
                        .foregroundStyle(isSelected ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
                        .lineLimit(1)
                        .truncationMode(name == account.address ? .middle : .tail)
                        .layoutPriority(-1)
                    if unread > 0 {
                        MacUnreadBadge(count: unread)
                            .transition(.scale(scale: 0.6).combined(with: .opacity))
                    }
                }
            }
            .padding(.horizontal, Theme.Spacing.s)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background {
                if hovering && !isSelected {
                    Capsule().fill(.fill.quaternary)
                }
            }
            .contentShape(.capsule)
            .animation(Theme.Motion.flip, value: unread > 0)
        }
        .buttonStyle(.plain)
        .focusable(false)
        .onHover { over in withAnimation(Theme.Motion.hover) { hovering = over } }
        .help(account.displayTitle)
        .accessibilityLabel(Text(account.displayTitle))
        .accessibilityValue(Text(unread > 0 ? AccountsCopy.unread(unread) : ""))
        .accessibilityAddTraits(isSelected ? [.isSelected] : [])
    }

    private func icon(badge: Int) -> some View {
        Image(systemName: account.symbolName)
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(account.tint)
            .overlay(alignment: .topTrailing) {
                if badge > 0 {
                    MacUnreadBadge(count: badge)
                        .offset(x: 9, y: -6)
                        .transition(.scale(scale: 0.6).combined(with: .opacity))
                }
            }
            .overlay(alignment: .bottomTrailing) {
                if account.needsSignIn {
                    Image(systemName: "exclamationmark.circle.fill")
                        .font(.system(size: 9, weight: .bold))
                        .foregroundStyle(.orange)
                        .background(.background, in: .circle)
                        .offset(x: 5, y: 3)
                        .help(AccountsCopy.signedOutTitle(account.displayTitle))
                }
            }
    }
}

/// A count in a red capsule, as the Dock badges an app.
private struct MacUnreadBadge: View {
    let count: Int

    private static let font = NSFont.systemFont(ofSize: 10, weight: .semibold)

    static func text(_ count: Int) -> String { count > 99 ? "99+" : "\(count)" }

    static func width(_ count: Int) -> CGFloat {
        max(15, ceil((text(count) as NSString).size(withAttributes: [.font: font]).width) + 8)
    }

    var body: some View {
        Text(Self.text(count))
            .font(Font(Self.font))
            .foregroundStyle(.white)
            .padding(.horizontal, 4)
            .frame(minWidth: 15, minHeight: 15)
            .background(.red, in: .capsule)
            .fixedSize()
            .accessibilityHidden(true)
    }
}

// MARK: - Mode

extension View {
    /// No sidebar to show while the pages take its place. Goes on the sidebar column, the only
    /// place the split view reads it from.
    func hidesSidebarToggleForPages() -> some View {
        modifier(SidebarToggleForPages())
    }

    /// By Account takes the sidebar's place with the pages; Together puts it back as it was.
    func accountPages(columns: Binding<NavigationSplitViewVisibility>) -> some View {
        modifier(AccountPagesMode(columns: columns))
    }
}

private struct SidebarToggleForPages: ViewModifier {
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        content.toolbar(removing: model.pagesAccounts ? .sidebarToggle : nil)
    }
}

private struct AccountPagesMode: ViewModifier {
    @Binding var columns: NavigationSplitViewVisibility

    @Environment(AppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @SceneStorage("xenia.sidebarHiddenBeforePages") private var sidebarWasHidden = false

    func body(content: Content) -> some View {
        let paging = model.pagesAccounts
        content
            .onChange(of: paging, initial: true) { old, paging in
                if paging {
                    if !old { sidebarWasHidden = columns != .all }
                    showCurrentPage()
                    show(.doubleColumn)
                } else if old {
                    show(sidebarWasHidden ? .doubleColumn : .all)
                }
            }
            // View > Show Sidebar, or a window widening, would bring it back over the pages.
            .onChange(of: columns) { _, shown in
                if model.pagesAccounts, shown == .all { columns = .doubleColumn }
            }
            .onChange(of: model.navigation.sidebar) { showCurrentPage() }
            .onChange(of: model.accounts.map(\.id)) { showCurrentPage() }
    }

    /// The list column always shows an account's page: the one chosen, else the one the open
    /// conversation is in, else the first.
    private func showCurrentPage() {
        guard model.pagesAccounts else { return }
        let navigation = model.navigation
        let ids = model.accounts.map(\.id)
        let candidates = [navigation.sidebar.accountID, navigation.page, navigation.selected?.accountId]
        guard let id = candidates.compactMap({ $0 }).first(where: ids.contains) ?? ids.first else { return }
        if navigation.sidebar != .account(id) || navigation.page != id { navigation.showPage(id) }
    }

    private func show(_ visibility: NavigationSplitViewVisibility) {
        guard columns != visibility else { return }
        withAnimation(reduceMotion ? nil : Theme.Motion.panel) { columns = visibility }
    }
}

// MARK: - Commands

/// View menu items while the pages show: ⌘1 to ⌘9 for each account's page, and the next and
/// previous one as Safari moves between tabs.
struct AccountPageCommands: View {
    let model: AppModel

    var body: some View {
        let accounts = Array(model.accounts.prefix(9))
        ForEach(Array(accounts.enumerated()), id: \.element.id) { index, account in
            Button(account.listName(among: model.accounts)) { show(index) }
                .keyboardShortcut(KeyEquivalent(Character(String(index + 1))))
                .disabled(model.phase != .ready)
        }
        Divider()
        Button(OrganizeCopy.previousAccount) { step(-1) }
            .keyboardShortcut("[", modifiers: [.command, .shift])
            .disabled(model.phase != .ready)
        Button(OrganizeCopy.nextAccount) { step(1) }
            .keyboardShortcut("]", modifiers: [.command, .shift])
            .disabled(model.phase != .ready)
        Divider()
    }

    private var current: Int {
        model.navigation.page.flatMap { id in model.accounts.firstIndex { $0.id == id } } ?? 0
    }

    private func step(_ offset: Int) {
        guard let next = PagerPhysics.neighbor(of: current, by: offset, count: model.accounts.count) else { return }
        show(next)
    }

    private func show(_ index: Int) {
        guard model.accounts.indices.contains(index) else { return }
        model.showMainWindow()
        model.navigation.showPage(model.accounts[index].id)
    }
}
