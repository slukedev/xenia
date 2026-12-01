import SwiftUI
import XeniaCore

/// What's shared and a message to go with it, then the conversations, newest first: choose one
/// and Send. On iPhone a suggestion picked from the share sheet's top row arrives already chosen.
struct ShareView: View {
    @Bindable var model: ShareModel
    @State private var confirmsStop = false

    var body: some View {
        chrome
            .confirmationDialog(ShareCopy.stopTitle, isPresented: $confirmsStop, titleVisibility: .visible) {
                Button(ShareCopy.stop, role: .destructive) { model.cancel() }
                Button(ShareCopy.keepSending, role: .cancel) {}
            } message: {
                Text(ShareCopy.stopMessage)
            }
            .alert(ShareCopy.failedTitle, isPresented: failed) {
                Button(ShareCopy.tryAgain) { model.send() }
                if model.canSendLater {
                    Button(ShareCopy.sendLater) { model.sendLater() }
                }
                Button(ShareCopy.cancel, role: .cancel) {}
            } message: {
                Text(model.failure ?? "")
            }
            .sensoryFeedback(.success, trigger: model.sentCount)
            .sensoryFeedback(trigger: model.failure) { _, new in new == nil ? nil : .error }
    }

    private func cancel() {
        if model.isSending { confirmsStop = true } else { model.cancel() }
    }

    #if os(macOS)
    /// The Mac's share sheet: a title, the content, then Cancel and Send at the bottom right, as
    /// every Mac share extension lays them out.
    private var chrome: some View {
        VStack(spacing: 0) {
            Text(ShareCopy.title)
                .font(.headline)
                .padding(.vertical, Theme.Spacing.m)
            Divider()
            content
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            Divider()
            HStack(spacing: Theme.Spacing.m) {
                if model.isSending, let target = model.selected {
                    ProgressView(value: model.progress)
                        .frame(maxWidth: 140)
                        .accessibilityLabel(Text(ShareCopy.sending(to: target.name)))
                }
                Spacer()
                Button(ShareCopy.cancel, role: .cancel, action: cancel)
                    .keyboardShortcut(.cancelAction)
                Button(ShareCopy.send) { model.send() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.canSend)
            }
            .padding(Theme.Spacing.l)
        }
        .frame(minWidth: 380, idealWidth: 420, minHeight: 440, idealHeight: 520)
    }
    #else
    private var chrome: some View {
        NavigationStack {
            content
                .navigationTitle(ShareCopy.title)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button(ShareCopy.cancel, role: .cancel, action: cancel)
                    }
                    ToolbarItem(placement: .confirmationAction) {
                        Button(ShareCopy.send) { model.send() }
                            .disabled(!model.canSend)
                    }
                }
        }
        .interactiveDismissDisabled(model.isSending)
    }
    #endif

    /// The corner radius of the box the preview sits in: an inset grouped section on iPhone.
    #if os(macOS)
    private static let sectionRadius: CGFloat = 12
    #else
    private static let sectionRadius: CGFloat = 26
    #endif

    private var failed: Binding<Bool> {
        Binding(get: { model.failure != nil }, set: { if !$0 { model.failure = nil } })
    }

    @ViewBuilder
    private var content: some View {
        switch model.phase {
        case .opening:
            ProgressView()
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .locked:
            ContentUnavailableView {
                Label(ShareCopy.lockedTitle, systemImage: "lock.fill")
            } description: {
                Text(ShareCopy.lockedMessage)
            } actions: {
                Button(ShareCopy.unlock) { model.unlock() }
                    .buttonStyle(.borderedProminent)
            }
        case .signedOut:
            ContentUnavailableView(ShareCopy.signedOutTitle, systemImage: "person.crop.circle", description: Text(ShareCopy.signedOutMessage))
        case .failed:
            ContentUnavailableView(ShareCopy.openFailedTitle, systemImage: "exclamationmark.triangle", description: Text(ShareCopy.openFailedMessage))
        case .ready:
            list
        }
    }

    #if os(macOS)
    private var list: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: Theme.Spacing.s) {
                SharedPreview(content: model.content)
                    .background(.fill.quaternary, in: .rect(cornerRadius: Self.sectionRadius))
                    .containerShape(.rect(cornerRadius: Self.sectionRadius))
                    .padding(.horizontal, Theme.Spacing.l)
                TextField(ShareCopy.messagePlaceholder, text: $model.comment, axis: .vertical)
                    .lineLimit(1...4)
                    .textFieldStyle(.roundedBorder)
                    .disabled(model.isCommitted)
                    .padding(.horizontal, Theme.Spacing.l)
                if let note {
                    Text(note)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, Theme.Spacing.l)
                }
                TextField(ShareCopy.search, text: $model.query)
                    .textFieldStyle(.roundedBorder)
                    .padding(.horizontal, Theme.Spacing.l)
            }
            .padding(.vertical, Theme.Spacing.m)
            targets
                .listStyle(.inset)
                .scrollContentBackground(.hidden)
        }
    }
    #else
    private var list: some View {
        List {
            Section {
                // The preview fills its own section, its corners concentric with the section's.
                SharedPreview(content: model.content)
                    .containerShape(.rect(cornerRadius: Self.sectionRadius))
                    .listRowInsets(EdgeInsets())
            }
            Section {
                TextField(ShareCopy.messagePlaceholder, text: $model.comment, axis: .vertical)
                    .lineLimit(1...4)
                    .disabled(model.isCommitted)
            } footer: {
                if let note {
                    Text(note)
                }
            }
            Section(ShareCopy.recent) {
                rows
            }
        }
        .listStyle(.insetGrouped)
        .searchable(text: $model.query, placement: .navigationBarDrawer(displayMode: .always), prompt: ShareCopy.search)
        .overlay { emptyState }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if model.isSending, let target = model.selected {
                VStack(alignment: .leading, spacing: Theme.Spacing.s) {
                    Text(ShareCopy.sending(to: target.name))
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                    ProgressView(value: model.progress)
                }
                .padding(.horizontal, Theme.Spacing.l)
                .padding(.vertical, Theme.Spacing.m)
                .background(.bar)
                .transition(.move(edge: .bottom).combined(with: .opacity))
                .accessibilityElement(children: .combine)
            }
        }
        .animation(Theme.Motion.panel, value: model.isSending)
    }
    #endif

    #if os(macOS)
    private var targets: some View {
        List { rows }
            .overlay { emptyState }
    }
    #endif

    private var rows: some View {
        ForEach(model.shown, id: \.self) { target in
            ShareTargetRow(target: target, model: model, isSelected: ShareModel.key(target) == model.selectedID) {
                model.selectedID = ShareModel.key(target)
            }
            .disabled(model.isCommitted)
        }
    }

    @ViewBuilder
    private var emptyState: some View {
        if model.targets.isEmpty {
            ContentUnavailableView(ShareCopy.noConversationsTitle, systemImage: "bubble.left.and.bubble.right", description: Text(ShareCopy.noConversationsMessage))
        } else if model.shown.isEmpty {
            ContentUnavailableView.search(text: model.query)
        }
    }

    private var note: String? {
        guard let content = model.content else { return nil }
        if content.pieces.isEmpty { return ShareCopy.unreadable }
        if model.sendsLater { return ShareCopy.sendsLater }
        if content.hadFailures { return ShareCopy.someUnreadable }
        return nil
    }
}
