import Foundation
import XeniaCore

/// Every sentence the core's structured values become. The core never builds user-facing text;
/// it hands over enums, and this file puts them into words, localizably.
enum Copy {
    // MARK: Message bodies

    /// One line for a list, a quote or a notification. `sender` prefixes emotes ("Maya waves").
    static func preview(of body: Body, sender: String? = nil) -> String {
        switch body {
        case .text(let text), .notice(let text):
            return text
        case .emote(let text):
            return sender.map { String(localized: "preview.emote", defaultValue: "\($0) \(text)", comment: "An emote: who, then what they did (Maya waves)") } ?? text
        case .image(let caption):
            return caption ?? String(localized: "Photo")
        case .video(let caption):
            return caption ?? String(localized: "Video")
        case .audio(let caption):
            return caption ?? String(localized: "Audio")
        case .voice:
            return String(localized: "Voice Message")
        case .file(let name, let caption):
            return caption ?? name
        case .sticker(let description):
            return description.isEmpty ? String(localized: "Sticker") : description
        case .poll(let question):
            return String(localized: "Poll: \(question)")
        case .location:
            return String(localized: "Location")
        case .gallery(let count):
            return String(inflecting: "^[\(count) Photo](inflect: true)")
        case .deleted:
            return String(localized: "Message deleted")
        case .encrypted:
            return String(localized: "Encrypted message")
        case .unsupported:
            return String(localized: "Message")
        case .invite:
            return String(localized: "Invited you")
        }
    }

    /// An SF Symbol that stands in for media in previews, if the body is media.
    static func symbol(for body: Body) -> String? {
        switch body {
        case .image, .gallery: "photo"
        case .video: "video"
        case .audio: "waveform"
        case .voice: "mic"
        case .file: "doc"
        case .location: "location"
        case .poll: "chart.bar.xaxis"
        case .encrypted: "lock"
        default: nil
        }
    }

    /// A video sent as a GIF (WhatsApp and Telegram send them that way): its badge, and what
    /// VoiceOver calls it.
    static var gif: String {
        String(localized: "GIF", comment: "A short silent looping video, as messaging apps call it")
    }

    /// What tapping a GIF does while animations are off.
    static var gifPlayHint: String {
        String(localized: "Plays it")
    }

    // MARK: Notes

    static func note(_ note: Note) -> String {
        switch note {
        case .membership(let name, let isYou, let change):
            return membership(name: name, isYou: isYou, change: change)
        case .renamed(let old, let new):
            return String(localized: "\(old) is now \(new)")
        case .roomNamed(let by, let byYou, let name):
            return byYou ? String(localized: "You named the conversation “\(name)”") : String(localized: "\(by) named the conversation “\(name)”")
        case .topicChanged(let by, let byYou):
            return byYou ? String(localized: "You changed the topic") : String(localized: "\(by) changed the topic")
        case .photoChanged(let by, let byYou):
            return byYou ? String(localized: "You changed the conversation photo") : String(localized: "\(by) changed the conversation photo")
        case .encryptionEnabled:
            return String(localized: "Messages in this conversation are end-to-end encrypted")
        case .created(let by, let byYou):
            return byYou ? String(localized: "You started the conversation") : String(localized: "\(by) started the conversation")
        case .callStarted(let by, let byYou):
            return byYou ? String(localized: "You started a call") : String(localized: "\(by) started a call")
        }
    }

    private static func membership(name: String, isYou: Bool, change: MembershipNote) -> String {
        switch (change, isYou) {
        case (.joined, true): String(localized: "You joined")
        case (.joined, false): String(localized: "\(name) joined")
        case (.left, true): String(localized: "You left")
        case (.left, false): String(localized: "\(name) left")
        case (.invited, true): String(localized: "You were invited")
        case (.invited, false): String(localized: "\(name) was invited")
        case (.declinedInvite, true): String(localized: "You declined the invitation")
        case (.declinedInvite, false): String(localized: "\(name) declined the invitation")
        case (.inviteWithdrawn, true): String(localized: "Your invitation was withdrawn")
        case (.inviteWithdrawn, false): String(localized: "\(name)’s invitation was withdrawn")
        case (.removed, true): String(localized: "You were removed")
        case (.removed, false): String(localized: "\(name) was removed")
        case (.banned, true): String(localized: "You were banned")
        case (.banned, false): String(localized: "\(name) was banned")
        case (.removedAndBanned, true): String(localized: "You were removed and banned")
        case (.removedAndBanned, false): String(localized: "\(name) was removed and banned")
        case (.unbanned, true): String(localized: "You were unbanned")
        case (.unbanned, false): String(localized: "\(name) was unbanned")
        case (.askedToJoin, true): String(localized: "You asked to join")
        case (.askedToJoin, false): String(localized: "\(name) asked to join")
        }
    }

    /// "Maya joined and 4 other changes".
    static func noteGroup(_ notes: [NoteLine]) -> String {
        guard let first = notes.first else { return "" }
        let others = notes.count - 1
        let lead: String = note(first.note)
        let value: String.LocalizationValue = "\(lead) and ^[\(others) other change](inflect: true)"
        return String(inflecting: value)
    }

    // MARK: Conversation rows

    /// The second line of a conversation row.
    static func preview(_ room: ConversationSummary) -> String {
        switch room.preview {
        case .invite(let inviter):
            return inviterLabel(name: inviter, id: room.inviterId).map { String(localized: "\($0) invited you") } ?? String(localized: "You were invited")
        case .empty(let isEncrypted):
            return isEncrypted ? String(localized: "Encrypted conversation") : String(localized: "No messages yet")
        case .note(let note):
            return Copy.note(note)
        case .message(let sender, let body, _, _):
            let prefix = senderPrefix(sender, body: body)
            let text = messageText(sender, body: body, roomName: room.name)
            return prefix.map { String(localized: "preview.withSender", defaultValue: "\($0) \(text)", comment: "A group's last message after who sent it (Maya: See you there)") } ?? text
        }
    }

    /// "You:" or "Maya:" before a message in a group's row; nothing in one-to-one chats or for
    /// emotes (which read "Maya waves").
    static func senderPrefix(_ sender: PreviewSender?, body: Body) -> String? {
        if case .emote = body { return nil }
        switch sender {
        case .you: return String(localized: "You:")
        case .other(let firstName): return String(localized: "\(firstName):")
        case nil: return nil
        }
    }

    static func messageText(_ sender: PreviewSender?, body: Body, roomName: String) -> String {
        switch sender {
        case .you: preview(of: body, sender: String(localized: "You"))
        case .other(let firstName): preview(of: body, sender: firstName)
        case nil: preview(of: body, sender: roomName)
        }
    }

    // MARK: Errors

    /// Attaching on a server with nowhere to put files.
    static let filesUnavailable = String(localized: "This account’s server doesn’t accept photos or files.")

    /// Creating a group on a server with nowhere to hold groups.
    static let noGroupService = String(localized: "Your server doesn’t host groups. Ask its administrator to turn them on.")

    static func error(_ error: Error) -> String {
        guard let xenia = error as? XeniaError else {
            return String(localized: "Something went wrong. Try again in a moment.")
        }
        switch xenia {
        case .InvalidCredentials:
            return String(localized: "The username or password is incorrect. Check them and try again.")
        case .UserDeactivated:
            return String(localized: "This account has been deactivated. Contact your server’s administrator for help.")
        case .RateLimited:
            return String(localized: "Too many attempts. Wait a moment and try again.")
        case .ServerUnreachable:
            return String(localized: "Xenia can’t reach the server. Check the address and your internet connection, then try again.")
        case .NotAServer:
            return String(localized: "That address doesn’t lead to a server Xenia can use. Check it and try again.")
        case .CertificateInvalid:
            return String(localized: "The server’s certificate isn’t valid, so Xenia won’t connect to it. Contact its administrator.")
        case .UnknownAccount:
            return String(localized: "That account isn’t on this device any more.")
        case .Unsupported:
            return String(localized: "This account can’t do that.")
        case .RegistrationClosed:
            return String(localized: "This server isn’t taking new accounts. Try another server or ask for an invitation.")
        case .UsernameTaken:
            return String(localized: "That name is taken. Try another one.")
        case .InvalidUsername:
            return String(localized: "This server doesn’t allow that username. Try one with only letters and numbers.")
        case .UndecidedDevices:
            return String(localized: "New devices joined this conversation. Accept or verify them, then send again.")
        case .EncryptionFailed:
            return String(localized: "Xenia couldn’t encrypt this message, so it wasn’t sent. Try again once they’ve opened their app.")
        case .WeakPassword:
            return String(localized: "Choose a longer password with a mix of letters, numbers and symbols.")
        case .InviteInvalid:
            return String(localized: "That invitation has expired or was already used. Ask for a new one.")
        case .InsecureServer:
            return String(localized: "This server doesn’t use a secure connection, so Xenia won’t send your password to it. Use its https address.")
        case .SlidingSyncUnsupported:
            return String(localized: "This server doesn’t support the sync Xenia needs. Ask its administrator to update it, or use another server.")
        case .PasswordLoginUnsupported:
            return String(localized: "This server only signs in through its website, which Xenia doesn’t support yet. Use another server for now.")
        case .NotSignedIn:
            return String(localized: "You’re signed out. Sign in again to continue.")
        case .NotFound:
            return String(localized: "Xenia couldn’t find that. It may have been deleted, or you may no longer have access.")
        case .Forbidden:
            return String(localized: "You don’t have permission to do that here. Ask an admin of the conversation.")
        case .PasswordRequired:
            return String(localized: "Enter your account password to continue.")
        case .InvalidRecoveryKey:
            return String(localized: "That recovery key didn’t work. Check each character and try again.")
        case .TooLarge:
            return String(localized: "That’s too large for your server. Try a smaller file.")
        case .FileTooLarge(let maxBytes):
            let limit = Int64(clamping: maxBytes).formatted(.byteCount(style: .file))
            return String(localized: "Your server takes files up to \(limit). Try a smaller one.")
        case .FilesUnavailable:
            return filesUnavailable
        case .FromStranger:
            return String(localized: "Tap to load this photo.")
        case .ProfileChangeDisabled:
            return String(localized: "Your server doesn’t allow changing your profile. Contact its administrator for help.")
        case .PhotoNotAccepted:
            return String(localized: "Your server didn’t accept this photo. Try a different one.")
        case .Generic:
            return String(localized: "Something went wrong. Try again in a moment.")
        }
    }
}

extension Copy {
    // MARK: Archive

    /// What the Archived row holds, for VoiceOver: "4 conversations, 2 unread".
    static func archived(_ summary: ArchiveSummary) -> String {
        let total = String(inflecting: "^[\(Int(summary.count)) conversation](inflect: true)")
        guard summary.unread > 0 else { return total }
        return String(localized: "\(total), \(Int(summary.unread)) unread", comment: "Archived conversations: how many, then how many have something new")
    }

    // MARK: Profile photo

    /// Why the profile photo couldn't change, said about the photo where the core knows more.
    static func profilePhotoError(_ error: Error) -> String {
        switch error as? XeniaError {
        case .ProfileChangeDisabled?:
            String(localized: "Your server doesn’t allow changing your photo. Contact its administrator for help.")
        case .PhotoNotAccepted?, .TooLarge?:
            String(localized: "Your server didn’t accept this photo. Try a different one.")
        default:
            Copy.error(error)
        }
    }
}

extension Copy {
    // MARK: Invitations

    /// Who invited you, with their address beside the name, so a borrowed name can't pass for
    /// someone you know: "Maya (@maya:example.org)".
    static func inviterLabel(name: String?, id: String?) -> String? {
        guard let id, !id.isEmpty else { return name }
        guard let name, !name.isEmpty, name != id else { return id }
        return String(localized: "inviter.withID", defaultValue: "\(name) (\(id))", comment: "Who sent an invitation: their name, then their address")
    }

    /// Where the composer would be: "Maya invited you to chat." or "Maya invited you to join."
    static func invitation(from inviter: String?, isDirect: Bool) -> String {
        guard let inviter else { return String(localized: "You’re invited.") }
        return isDirect
            ? String(localized: "\(inviter) invited you to chat.")
            : String(localized: "\(inviter) invited you to join.")
    }
}

extension Copy {
    // MARK: Renaming

    static let renameEllipsis = String(localized: "Rename…")
    static let rename = String(localized: "Rename")
    static let renameTitle = String(localized: "Rename Conversation")
    static let renamePlaceholder = String(localized: "Name")
    /// Renaming an XMPP contact, or a group someone else owns, changes only what I call it.
    static let renamesOnlyForYou = String(localized: "Only you see this name.")
}
