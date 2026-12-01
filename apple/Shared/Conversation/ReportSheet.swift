import XeniaCore
import SwiftUI

/// Report: sends a message to the server's administrators, with an optional reason, and can
/// block its sender in the same step.
struct ReportSheet: View {
    let message: TimelineMessage

    @Environment(AppModel.self) private var model
    @Environment(ConversationModel.self) private var conversation
    @Environment(\.dismiss) private var dismiss
    @State private var reason = ""
    @State private var alsoBlock = false
    @State private var isSending = false
    @State private var error: String?
    @FocusState private var reasonFocused: Bool

    private var server: String {
        model.account(conversation.ref.accountId)?.server.map(SignInModel.display) ?? String(localized: "your server")
    }

    var body: some View {
        #if os(macOS)
        MacSheet {
            MacSheetHeader("Report Message", subtitle: explanation)
            VStack(alignment: .leading, spacing: Theme.Spacing.m) {
                TextField("Reason (Optional)", text: $reason, axis: .vertical)
                    .lineLimit(3...6)
                    .textFieldStyle(.roundedBorder)
                    .focused($reasonFocused)
                Toggle("Block \(message.senderName)", isOn: $alsoBlock)
            }
            .padding(.horizontal, MacSheetMetrics.margin)
            .padding(.top, Theme.Spacing.xs)
        } actions: {
            SheetCancelButton { dismiss() }
            Button("Report", action: report)
                .sheetPrimaryAction()
                .disabled(isSending)
        }
        .defaultFocus($reasonFocused, true)
        .errorAlert("Couldn’t Report the Message", message: $error)
        #else
        NavigationStack {
            Form {
                Section {
                    TextField("Reason (Optional)", text: $reason, axis: .vertical)
                        .lineLimit(3...6)
                        .focused($reasonFocused)
                } footer: {
                    Text(explanation)
                }
                Section {
                    Toggle("Block \(message.senderName)", isOn: $alsoBlock)
                } footer: {
                    Text("You won’t see their messages or invitations.")
                }
            }
            .navigationTitle("Report Message")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", role: .cancel) { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Report", role: .confirm, action: report)
                        .disabled(isSending)
                }
            }
            .onAppear { reasonFocused = true }
        }
        .errorAlert("Couldn’t Report the Message", message: $error)
        #endif
    }

    private var explanation: String {
        if conversation.encryption.isEncrypted {
            // The server only ever had the encrypted message.
            return String(localized: "The administrators of \(server) will see who sent this message and your reason. It’s encrypted, so they can’t read it. \(message.senderName) won’t be told.")
        }
        return String(localized: "The administrators of \(server) will see this message and who sent it. \(message.senderName) won’t be told.")
    }

    @State private var reported = false

    private func report() {
        isSending = true
        Task {
            do {
                // Reported once, even if blocking needs another try.
                if !reported {
                    try await conversation.report(message, reason: reason.trimmingCharacters(in: .whitespacesAndNewlines))
                    reported = true
                }
            } catch {
                isSending = false
                self.error = Copy.error(error)
                return
            }
            if alsoBlock {
                do {
                    try await model.messenger.block(accountId: conversation.ref.accountId, userId: message.senderId)
                } catch {
                    isSending = false
                    self.error = String(localized: "The message was reported, but \(message.senderName) couldn’t be blocked. Try again.")
                    return
                }
            }
            dismiss()
        }
    }
}
