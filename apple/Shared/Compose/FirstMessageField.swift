import SwiftUI

/// The message field at the bottom of New Message, drawn as the conversation's composer is:
/// Return sends, Shift or Option-Return starts a new line, and Send shows its progress.
struct FirstMessageField<Focus: Hashable>: View {
    @Binding var text: String
    let placeholder: String
    let canSend: Bool
    let isSending: Bool
    let sendLabel: String
    /// Create or Open, in Send's place while nothing is written (the Mac; the iPhone has it in
    /// the toolbar).
    var startTitle: String?
    let focus: FocusState<Focus?>.Binding
    let focusValue: Focus
    /// Photos and files pasted into the field, waiting for Send.
    var staged: StagedAttachments?
    let send: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let staged, !staged.isEmpty {
                ComposerAttachments(staged: staged)
                    .transition(.opacity)
            }
            row
        }
        .glassEffect(.regular.interactive(), in: .rect(cornerRadius: fieldRadius, style: .continuous))
        .animation(reduceMotion ? .easeOut(duration: 0.15) : Theme.Motion.panel, value: staged?.isEmpty)
        .onChange(of: focus.wrappedValue == focusValue) { _, focused in
            guard focused, let staged else { return }
            // After focus lands, when the field's text view is the one taking the keys.
            DispatchQueue.main.async {
                #if os(macOS)
                guard let editor = NSApp.keyWindow?.firstResponder as? NSTextView else { return }
                ComposerPaste.install(on: editor) { pasteboard, plan in staged.stage(from: pasteboard, plan: plan) }
                #else
                guard let textView = ComposerPaste.focusedTextView else { return }
                ComposerPaste.install(on: textView) { providers in staged.stage(providers) }
                #endif
            }
        }
    }

    private var row: some View {
        // Create sits on the field's text baseline, as a word beside the words; the round Send
        // button sits in the bottom corner, as the conversation's does.
        HStack(alignment: startTitle == nil ? .bottom : .lastTextBaseline, spacing: Theme.Spacing.xs) {
            TextField(placeholder, text: $text, axis: .vertical)
                .textFieldStyle(.plain)
                .lineLimit(1...6)
                .focused(focus, equals: focusValue)
                .padding(.leading, Theme.Spacing.m)
                .padding(.vertical, 9)
                .onKeyPress(.return, phases: .down) { press in
                    if !press.modifiers.isDisjoint(with: [.shift, .option]) {
                        #if os(macOS)
                        (NSApp.keyWindow?.firstResponder as? NSTextView)?.insertNewlineIgnoringFieldEditor(nil)
                        return .handled
                        #else
                        return .ignored
                        #endif
                    }
                    #if os(macOS)
                    if (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() == true { return .ignored }
                    #endif
                    DispatchQueue.main.async { send() }
                    return .handled
                }
            Group {
                if let startTitle {
                    startButton(startTitle)
                        .id(startTitle)
                        .transition(.blurReplace)
                } else {
                    sendButton
                        .transition(.blurReplace)
                }
            }
            .padding(.trailing, startTitle == nil ? Theme.Spacing.xs : 6)
            .padding(.bottom, startTitle == nil ? 4 : 0)
        }
        .animation(Theme.Motion.flip, value: startTitle)
    }

    private func startButton(_ title: String) -> some View {
        Button(action: send) {
            ZStack {
                Text(title).opacity(isSending ? 0 : 1)
                if isSending {
                    ProgressView()
                        .controlSize(.mini)
                        .tint(.white)
                        .environment(\.colorScheme, .dark)
                }
            }
            .animation(Theme.Motion.flip, value: isSending)
        }
        .buttonStyle(.borderedProminent)
        .buttonBorderShape(.capsule)
        .controlSize(.small)
        .tint(Color.ownBubble)
        .disabled(!canSend)
        .keyboardShortcut(KeyboardShortcut(.return, modifiers: .command))
        .accessibilityLabel(Text(isSending ? ComposeCopy.sending : title))
    }

    private var sendButton: some View {
        Button(action: send) {
            ZStack {
                Circle()
                    .fill(canSend || isSending ? AnyShapeStyle(Color.ownBubble) : AnyShapeStyle(Color.secondary.opacity(0.35)))
                // The arrow turns into the spinner inside the same circle while it sends.
                if isSending {
                    ProgressView()
                        .controlSize(.small)
                        .tint(.white)
                        .environment(\.colorScheme, .dark)
                        .transition(.scale(scale: 0.5).combined(with: .opacity))
                } else {
                    Image(systemName: "arrow.up")
                        .font(.system(size: size * 0.5, weight: .bold))
                        .foregroundStyle(.white)
                        .transition(.scale(scale: 0.5).combined(with: .opacity))
                }
            }
            .frame(width: size, height: size)
            #if os(iOS)
            .tapTarget(size)
            #endif
        }
        .buttonStyle(.plain)
        .disabled(!canSend)
        .scaleEffect(canSend || isSending ? 1 : 0.92)
        .animation(Theme.Motion.flip, value: canSend)
        .animation(Theme.Motion.flip, value: isSending)
        .keyboardShortcut(KeyboardShortcut(.return, modifiers: .command))
        .accessibilityLabel(Text(isSending ? ComposeCopy.sending : sendLabel))
        #if os(macOS)
        .help(sendLabel)
        #endif
    }

    private var fieldRadius: CGFloat {
        #if os(macOS)
        18
        #else
        20
        #endif
    }

    private var size: CGFloat {
        #if os(macOS)
        26
        #else
        30
        #endif
    }
}
