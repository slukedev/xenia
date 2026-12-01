import SwiftUI

#if os(macOS)
/// One set of measures for every Mac sheet, so they all line up.
enum MacSheetMetrics {
    static let margin: CGFloat = 20
    static let formWidth: CGFloat = 460
    static let listWidth: CGFloat = 460
    /// Lists have no height of their own: this many rows show before they scroll.
    static let listHeight: CGFloat = 340

    @MainActor static var tallest: CGFloat {
        max(420, (NSScreen.main?.visibleFrame.height ?? 900) - 200)
    }
}

/// A Mac sheet as Mail and System Settings set one: the title at the top of the content, the
/// buttons in a row at the bottom trailing, and as tall as what's in it. No title band, no
/// toolbar band.
struct MacSheet<Content: View, Leading: View, Actions: View>: View {
    var width: CGFloat = MacSheetMetrics.formWidth
    /// A rule above the buttons, for content that scrolls up to them (a list).
    var dividesBar = false
    /// The content ends in a grouped form, whose own inset already spaces the buttons.
    var followsForm = false
    @ViewBuilder let content: Content
    @ViewBuilder let leading: Leading
    @ViewBuilder let actions: Actions

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            content
            if dividesBar { Divider() }
            MacSheetBar(followsForm: followsForm) { leading } actions: { actions }
        }
        .macSheetSize(width: width)
    }
}

extension MacSheet where Leading == EmptyView {
    init(
        width: CGFloat = MacSheetMetrics.formWidth,
        dividesBar: Bool = false,
        followsForm: Bool = false,
        @ViewBuilder content: () -> Content,
        @ViewBuilder actions: () -> Actions
    ) {
        self.init(width: width, dividesBar: dividesBar, followsForm: followsForm, content: content, leading: { EmptyView() }, actions: actions)
    }
}

/// A sheet's title, leading, with an optional mark beside it and a line under it.
struct MacSheetHeader<Icon: View>: View {
    let title: String
    var subtitle: String?
    @ViewBuilder let icon: Icon

    var body: some View {
        HStack(alignment: .center, spacing: Theme.Spacing.m) {
            icon
            VStack(alignment: .leading, spacing: Theme.Spacing.xxs) {
                Text(title)
                    .font(.title2.bold())
                    .lineLimit(2)
                    .accessibilityAddTraits(.isHeader)
                if let subtitle {
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 0)
        }
        .padding([.horizontal, .top], MacSheetMetrics.margin)
        .padding(.bottom, Theme.Spacing.m)
    }
}

extension MacSheetHeader where Icon == EmptyView {
    init(_ title: String, subtitle: String? = nil) {
        self.init(title: title, subtitle: subtitle) { EmptyView() }
    }
}

/// The buttons along a sheet's bottom: anything secondary leading, Cancel and the action
/// trailing with the action last, as the system sets them.
struct MacSheetBar<Leading: View, Actions: View>: View {
    /// Under a grouped form, whose own bottom inset already spaces the buttons.
    var followsForm = false
    @ViewBuilder let leading: Leading
    @ViewBuilder let actions: Actions

    var body: some View {
        HStack(spacing: Theme.Spacing.m) {
            leading
            Spacer(minLength: 0)
            actions
        }
        .controlSize(.regular)
        .padding(MacSheetMetrics.margin)
        .padding(.top, followsForm ? -MacSheetMetrics.margin : 0)
    }
}

/// Cancel, closing with Escape.
struct SheetCancelButton: View {
    var title = OrganizeCopy.cancel
    let action: () -> Void

    var body: some View {
        Button(title, role: .cancel, action: action)
            .keyboardShortcut(.cancelAction)
    }
}

extension View {
    /// A sheet's size: a set width, and as tall as its content. The sheet follows its ideal
    /// size as the content changes (a page swapped in, an error line); `.presentationSizing`
    /// would fix it at the first page's height.
    func macSheetSize(width: CGFloat = MacSheetMetrics.formWidth) -> some View {
        frame(width: width)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// The sheet's one action: prominent, and Return presses it.
    func sheetPrimaryAction() -> some View {
        buttonStyle(.borderedProminent)
            .keyboardShortcut(.defaultAction)
    }

    /// A grouped form in a sheet: its sections on the header's 20 pt margins (the form's own
    /// inset), as tall as they are. `top` is extra room above it, for a form that starts the
    /// sheet with its own hero.
    func macSheetForm(top: CGFloat = 0) -> some View {
        contentMargins(.horizontal, 0, for: .scrollContent)
            .contentMargins(.top, top, for: .scrollContent)
            .contentMargins(.bottom, 0, for: .scrollContent)
            .scrollBounceBehavior(.basedOnSize)
            .sheetFittedHeight()
    }

    /// Scrolling content (a grouped form, a scroll view) as tall as what's in it, up to what
    /// fits on screen.
    func sheetFittedHeight() -> some View {
        SheetFitLayout(tallest: MacSheetMetrics.tallest) { self }
    }
}

/// The height comes from the content's ideal size, never from anything measured and stored, so
/// AppKit has nothing to loop on.
private struct SheetFitLayout: Layout {
    let tallest: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let content = subviews.first else { return .zero }
        let width = proposal.width
        let natural = content.sizeThatFits(ProposedViewSize(width: width, height: nil))
        return CGSize(width: width ?? natural.width, height: min(natural.height, tallest))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}
#endif

extension EnvironmentValues {
    /// Closes the sheet a page is in, from whichever of its pages shows: the sheet root's own
    /// dismiss. Nil outside a sheet.
    @Entry var closeSheet: DismissAction?
    /// Whether this page is showing over the sheet's page before it; Back sets it false. Nil on
    /// a sheet's first page.
    @Entry var pageIsShown: Binding<Bool>?
}
