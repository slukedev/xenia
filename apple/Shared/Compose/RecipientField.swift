import SwiftUI

/// One header row of New Message or Add People: its label in a column wide enough for any of
/// them, so the fields line up, and the field beside it.
struct HeaderRow<Content: View>: View {
    let label: String
    @ViewBuilder let content: Content

    init(_ label: String, @ViewBuilder content: () -> Content) {
        self.label = label
        self.content = content()
    }

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Theme.Spacing.s) {
            ZStack(alignment: .leading) {
                ForEach([ComposeCopy.from, ComposeCopy.to, ComposeCopy.name], id: \.self) { Text($0).hidden() }
                Text(label)
            }
            .foregroundStyle(.secondary)
            .fixedSize()
            content
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.vertical, rowPadding)
    }

    private var rowPadding: CGFloat {
        #if os(macOS)
        Theme.Spacing.s
        #else
        Theme.Spacing.m
        #endif
    }
}

/// Someone in the To line. A tap selects them, a second removes them; selected, Backspace does.
struct RecipientToken: View {
    let name: String
    let isSelected: Bool
    let select: () -> Void
    let remove: () -> Void

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        Button {
            if isSelected { remove() } else { select() }
        } label: {
            HStack(spacing: 4) {
                Text(name)
                    .lineLimit(dynamicTypeSize.isAccessibilitySize ? 3 : 1)
                    .truncationMode(.middle)
                if isSelected {
                    Image(systemName: "xmark")
                        .font(.caption2.weight(.bold))
                        .transition(.opacity)
                        .accessibilityHidden(true)
                }
            }
            .foregroundStyle(isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(.tint))
            .padding(.horizontal, Theme.Spacing.s)
            .padding(.vertical, 3)
            .background(isSelected ? AnyShapeStyle(.tint) : AnyShapeStyle(.tint.opacity(0.14)), in: shape)
            .contentShape(shape)
        }
        .buttonStyle(.plain)
        .animation(Theme.Motion.press, value: isSelected)
        .contextMenu {
            Button(ComposeCopy.remove(name), systemImage: "minus.circle", role: .destructive, action: remove)
        }
        .accessibilityLabel(Text(name))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
        .accessibilityAction(named: Text(ComposeCopy.remove(name)), remove)
    }

    /// A capsule, rounding off less once a long name wraps at the largest sizes.
    private var shape: RoundedRectangle {
        RoundedRectangle(cornerRadius: dynamicTypeSize.isAccessibilitySize ? 14 : 100, style: .continuous)
    }
}

/// Tokens wrap like Mail's To line; the last subview (the typing field) takes what's left of
/// the last line, or a line of its own when too little is left.
struct RecipientsLayout: Layout {
    var spacing: CGFloat = 6
    var lineSpacing: CGFloat = 6
    var minimumField: CGFloat = 120

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? 320
        let height = arrange(width: width, subviews: subviews).map(\.maxY).max() ?? 0
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (frame, subview) in zip(arrange(width: bounds.width, subviews: subviews), subviews) {
            subview.place(
                at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY),
                proposal: ProposedViewSize(frame.size)
            )
        }
    }

    /// Frames in lines, each item centered on its line's height.
    private func arrange(width: CGFloat, subviews: Subviews) -> [CGRect] {
        var lines: [[(index: Int, size: CGSize, x: CGFloat)]] = [[]]
        var x: CGFloat = 0
        for (index, subview) in subviews.enumerated() {
            var size: CGSize
            if index == subviews.count - 1 {
                if x > 0, width - x < minimumField {
                    lines.append([])
                    x = 0
                }
                let fieldWidth = max(width - x, 0)
                size = CGSize(width: fieldWidth, height: subview.sizeThatFits(ProposedViewSize(width: fieldWidth, height: nil)).height)
            } else {
                size = subview.sizeThatFits(ProposedViewSize(width: width, height: nil))
                size.width = min(size.width, width)
                if x > 0, x + size.width > width {
                    lines.append([])
                    x = 0
                }
            }
            lines[lines.count - 1].append((index, size, x))
            x += size.width + spacing
        }
        var frames = [CGRect](repeating: .zero, count: subviews.count)
        var y: CGFloat = 0
        for line in lines where !line.isEmpty {
            let height = line.map(\.size.height).max() ?? 0
            for item in line {
                frames[item.index] = CGRect(
                    origin: CGPoint(x: item.x, y: y + (height - item.size.height) / 2),
                    size: item.size
                )
            }
            y += height + lineSpacing
        }
        return frames
    }
}

extension View {
    /// A small control that still takes a full-size tap around it.
    func tapTarget(_ side: CGFloat) -> some View {
        let reach = max(0, (Theme.Metrics.minTarget - side) / 2)
        return padding(reach).contentShape(.circle).padding(-reach)
    }
}
