import CoreImage
import Foundation
import XeniaCore
import Testing
@testable import Xenia

@Suite("XMPP links and codes")
struct OnboardingTests {
    private let work = "11111111-1111-1111-1111-111111111111"
    private let home = "22222222-2222-2222-2222-222222222222"

    @Test("An invitation opens Create Account on its server, carrying the link only when it's an invitation")
    func signUpLinks() {
        let invite = OnboardingRoute.route(.signUp(server: "chat.example.org", username: "maya", isInvite: true), raw: "xmpp:chat.example.org?register;preauth=x", accounts: [work])
        #expect(invite == .createAccount(SignUpPrefill(server: "chat.example.org", username: "maya", link: "xmpp:chat.example.org?register;preauth=x")))

        let open = OnboardingRoute.route(.signUp(server: "chat.example.org", username: nil, isInvite: false), raw: "xmpp:chat.example.org?register", accounts: [])
        #expect(open == .createAccount(SignUpPrefill(server: "chat.example.org")))

        // A web invitation page signs up on its host, read through the link.
        let page = OnboardingRoute.route(.invitePage(host: "invite.example.org"), raw: "https://invite.example.org/i/abc", accounts: [work])
        #expect(page == .createAccount(SignUpPrefill(server: "invite.example.org", link: "https://invite.example.org/i/abc")))
    }

    @Test("A contact code asks to add them with an account; without one it makes an account on their server first, if it can")
    func contactCodes() {
        let link = "xmpp:maya@example.org?roster;preauth=x"
        let withAccounts = OnboardingRoute.route(.contact(address: "maya@example.org", name: "Maya", isInvite: true, canSignUp: true), raw: link, accounts: [work, home])
        #expect(withAccounts == .addContact(link: link, address: "maya@example.org", name: "Maya", accounts: [work, home]))

        let signUpFirst = OnboardingRoute.route(.contact(address: "maya@example.org", name: nil, isInvite: true, canSignUp: true), raw: link, accounts: [])
        #expect(signUpFirst == .createAccount(SignUpPrefill(server: "example.org", link: link, contactLink: link)))

        let cannot = OnboardingRoute.route(.contact(address: "maya@example.org", name: nil, isInvite: false, canSignUp: false), raw: link, accounts: [])
        #expect(cannot == .needsAccount)
    }

    @Test("Chats, groups and bare addresses need an XMPP account and never act on their own")
    func addresses() {
        #expect(OnboardingRoute.route(.chat(address: "maya@example.org", body: "hi"), raw: "x", accounts: []) == .needsAccount)
        #expect(OnboardingRoute.route(.group(address: "club@rooms.example.org", hasPassword: false), raw: "x", accounts: []) == .needsAccount)
        #expect(OnboardingRoute.route(.address(address: "maya@example.org"), raw: "x", accounts: []) == .needsAccount)

        #expect(OnboardingRoute.route(.chat(address: "maya@example.org", body: "  hi  "), raw: "x", accounts: [work])
            == .openChat(address: "maya@example.org", body: "hi", accounts: [work]))
        // An empty draft is no draft.
        #expect(OnboardingRoute.route(.chat(address: "maya@example.org", body: " \n "), raw: "x", accounts: [work])
            == .openChat(address: "maya@example.org", body: nil, accounts: [work]))
        #expect(OnboardingRoute.route(.group(address: "club@rooms.example.org", hasPassword: true), raw: "x", accounts: [work, home])
            == .joinGroup(address: "club@rooms.example.org", accounts: [work, home]))
        #expect(OnboardingRoute.route(.address(address: "maya@example.org"), raw: "x", accounts: [home])
            == .openAddress(address: "maya@example.org", accounts: [home]))
    }

    @Test("What a link says about itself is kept short and on one line")
    func untrustedText() {
        #expect(OnboardingRoute.clean("  Maya\nChen  ") == "Maya Chen")
        #expect(OnboardingRoute.clean(" \n ") == nil)
        let long = OnboardingRoute.clean(String(repeating: "a", count: 200))
        #expect(long?.count == 65)
        #expect(long?.hasSuffix("…") == true)
        #expect(OnboardingRoute.cleanBody(String(repeating: "b", count: 5000))?.count == 2000)
    }

    @Test("Only text that is a link Xenia understands is read, trimmed")
    func parsing() {
        #expect(OnboardingRoute.parse("  xmpp:maya@example.org \n")?.raw == "xmpp:maya@example.org")
        #expect(OnboardingRoute.parse("") == nil)
        #expect(OnboardingRoute.parse("hello there") == nil)
        #expect(OnboardingRoute.parse("xmpp:" + String(repeating: "a", count: OnboardingRoute.maxLength) + "@example.org") == nil)
    }

    @Test("Each refusal of Create Account belongs to the field it's about", arguments: [
        (XeniaError.RegistrationClosed, SignUpField?.some(.server)),
        (.NotAServer, .server),
        (.ServerUnreachable, .server),
        (.UsernameTaken, .username),
        (.InvalidUsername, .username),
        (.WeakPassword, .password),
        (.InviteInvalid, .invitation),
        (.RateLimited, nil),
        (.Generic(message: "boom"), nil),
    ])
    func fieldOfError(error: XeniaError, field: SignUpField?) {
        #expect(SignUpField.of(error) == field)
    }

    @Test("A contact link is shared as a link when it is one")
    func contactLinkSharing() {
        #expect(ContactCode.url(for: "xmpp:maya@example.org?roster;preauth=x")?.scheme == "xmpp")
        #expect(ContactCode.url(for: "maya at example dot org") == nil)
    }

    @Test("The contact code reads back as exactly the link it was made from")
    func codeRoundTrip() throws {
        let link = "xmpp:maya@example.org?roster;preauth=9f8e7d"
        let code = try #require(QRCode.image(for: link))
        // One pixel per module is too small for the detector: scale it up on a white margin.
        let scaled = CIImage(cgImage: code).transformed(by: CGAffineTransform(scaleX: 8, y: 8))
        let canvas = CIImage(color: .white).cropped(to: scaled.extent.insetBy(dx: -64, dy: -64))
        let picture = scaled.composited(over: canvas)
        let image = try #require(CIContext().createCGImage(picture, from: picture.extent))
        #expect(QRCode.messages(in: image) == [link])
    }
}
