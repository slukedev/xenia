import Observation
import SwiftUI
import XeniaCore

/// A conversation's devices and what I've decided about each, loaded from the core and changed
/// through it.
@Observable
final class EncryptionDevices {
    let ref: ConversationRef
    private(set) var identities: [EncryptionIdentity]
    private(set) var isLoaded: Bool
    private(set) var failed = false
    /// Devices whose decision is on its way to the core.
    private(set) var working: Set<String> = []
    var error: String?

    /// Starts from `identities` when the caller already has them (a send that new devices held up).
    init(ref: ConversationRef, identities: [EncryptionIdentity]? = nil) {
        self.ref = ref
        self.identities = identities ?? []
        isLoaded = identities != nil
    }

    var arrangement: DeviceArrangement { DeviceArrangement(identities) }

    /// No device is waiting for a decision.
    var allDecided: Bool { !identities.contains { $0.trust == .needsDecision } }

    func load(model: AppModel) async {
        do {
            identities = try await model.messenger.encryptionIdentities(conversation: ref)
            failed = false
        } catch {
            failed = true
        }
        isLoaded = true
    }

    func isWorking(on identity: EncryptionIdentity) -> Bool {
        working.contains(Self.key(identity))
    }

    func set(_ trust: IdentityTrust, for identity: EncryptionIdentity, model: AppModel) async {
        let key = Self.key(identity)
        guard !working.contains(key) else { return }
        working.insert(key)
        defer { working.remove(key) }
        do {
            try await model.messenger.setIdentityTrust(accountId: ref.accountId, owner: identity.owner, deviceId: identity.deviceId, trust: trust)
            identities = identities.map { current in
                guard Self.key(current) == key else { return current }
                return EncryptionIdentity(
                    owner: current.owner, deviceId: current.deviceId, fingerprint: current.fingerprint,
                    trust: trust, isMine: current.isMine, isActive: current.isActive
                )
            }
        } catch {
            self.error = Copy.error(error)
        }
    }

    nonisolated static func key(_ identity: EncryptionIdentity) -> String {
        identity.owner + "\n" + identity.deviceId
    }
}

// MARK: - The lock's summary

/// What the lock in a conversation's header opens: whether it's end-to-end encrypted and with
/// what, how the other person's devices stand, the account it's sent from, and the switch where
/// the network lets each conversation choose. A sheet on iPhone, a popover on the Mac.
struct EncryptionSummary: View {
    let ref: ConversationRef
    /// The Mac shows the devices in a sheet of their own, closing the popover first.
    var openDevices: () -> Void = {}

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var devices: EncryptionDevices
    @State private var confirmingTurnOff = false
    @State private var switching: Bool?
    @State private var error: String?

    init(ref: ConversationRef, openDevices: @escaping () -> Void = {}) {
        self.ref = ref
        self.openDevices = openDevices
        _devices = State(initialValue: EncryptionDevices(ref: ref))
    }

    private var state: EncryptionState {
        model.encryptionState(ref) ?? .unknown
    }

    private var capabilities: AccountCapabilities? {
        model.account(ref.accountId)?.capabilities
    }

    var body: some View {
        content
            .task(id: ref) {
                guard capabilities?.deviceTrust == true else { return }
                await devices.load(model: model)
            }
            .confirmationDialog(EncryptionCopy.turnOffTitle, isPresented: $confirmingTurnOff, titleVisibility: .visible) {
                Button(EncryptionCopy.turnOff, role: .destructive) { setEncrypted(false) }
            } message: {
                Text(EncryptionCopy.turnOffMessage)
            }
            .errorAlert("Something Went Wrong", message: $error)
            .onChange(of: state) { switching = nil }
    }

    // MARK: Pieces both platforms share

    private var isEncrypted: Bool { switching ?? state.isEncrypted }

    private var heroTitle: String {
        isEncrypted ? AccountsCopy.encrypted : AccountsCopy.notEncrypted
    }

    private var heroProtocol: String? {
        if case .encrypted(let method) = state, isEncrypted { return EncryptionCopy.protocolName(method) }
        return nil
    }

    private var heroNote: String? {
        if case .encrypted(protocol: .omemo) = state, isEncrypted { return EncryptionCopy.olderProtocolNote }
        return nil
    }

    private var heroTile: some View {
        SettingsIconTile(
            systemImage: isEncrypted ? EncryptionLock.encryptedSymbol : EncryptionLock.notEncryptedSymbol,
            color: isEncrypted ? .green : .orange,
            baseSide: 36
        )
    }

    private var devicesTitle: String {
        guard let room = model.conversation(ref), room.isDm else { return EncryptionCopy.devices }
        return EncryptionCopy.devicesOf(firstName(name: room.name))
    }

    private var showsDevices: Bool { capabilities?.deviceTrust == true }

    /// Only a conversation whose state is known can be switched, and not one that can't be
    /// encrypted at all.
    private var showsSwitch: Bool {
        guard capabilities?.encryptionToggle == true else { return false }
        switch state {
        case .encrypted, .notEncrypted: return true
        case .unavailable, .unknown: return false
        }
    }

    private var summary: EncryptionCopy.Summary {
        EncryptionCopy.summary(devices.arrangement.otherDevices)
    }

    private var encryptionBinding: Binding<Bool> {
        Binding(get: { isEncrypted }, set: { on in
            if on { setEncrypted(true) } else { confirmingTurnOff = true }
        })
    }

    private func setEncrypted(_ on: Bool) {
        switching = on
        Task {
            do {
                // The switch holds its new place until the conversation says it changed.
                try await model.messenger.setConversationEncryption(conversation: ref, enabled: on)
            } catch {
                switching = nil
                self.error = Copy.error(error)
            }
        }
    }

    @ViewBuilder
    private var summaryValue: some View {
        if devices.isLoaded {
            let text = Text(EncryptionCopy.summaryText(summary))
            summary == .newDevice ? text.foregroundStyle(.ink(.orange)) : text.foregroundStyle(.secondary)
        } else {
            ProgressView().controlSize(.small)
        }
    }

    // MARK: iPhone

    #if os(iOS)
    private var content: some View {
        NavigationStack {
            Form {
                Section {
                    HStack(spacing: Theme.Spacing.m) {
                        heroTile
                        VStack(alignment: .leading, spacing: 2) {
                            Text(heroTitle).font(.headline)
                            if let heroProtocol {
                                Text(heroProtocol).font(.subheadline).foregroundStyle(.secondary)
                            }
                        }
                    }
                    .accessibilityElement(children: .combine)
                } footer: {
                    if let heroNote { Text(heroNote) }
                }
                if showsDevices || model.hasSeveralAccounts {
                    Section {
                        if showsDevices {
                            NavigationLink {
                                DevicesList(devices: devices, title: devicesTitle)
                            } label: {
                                LabeledContent(devicesTitle) { summaryValue }
                            }
                        }
                        sentFrom
                    }
                }
                if showsSwitch {
                    Section {
                        Toggle(EncryptionCopy.toggle, isOn: encryptionBinding)
                    }
                }
            }
            .navigationTitle(EncryptionCopy.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done", role: .close) { dismiss() }
                }
            }
        }
        .environment(\.accountID, ref.accountId)
    }
    #endif

    // MARK: Mac

    #if os(macOS)
    private var content: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: Theme.Spacing.m) {
                heroTile
                VStack(alignment: .leading, spacing: 1) {
                    Text(heroTitle).font(.headline)
                    if let heroProtocol {
                        Text(heroProtocol).foregroundStyle(.secondary)
                    }
                    if let heroNote {
                        Text(heroNote).font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
            .accessibilityElement(children: .combine)
            .padding(Theme.Spacing.l)
            if showsDevices || model.hasSeveralAccounts || showsSwitch {
                Divider().padding(.horizontal, Theme.Spacing.l)
                VStack(spacing: 0) {
                    if showsDevices {
                        Button {
                            dismiss()
                            openDevices()
                        } label: {
                            HStack(spacing: Theme.Spacing.xs) {
                                Text(devicesTitle)
                                Spacer(minLength: Theme.Spacing.m)
                                summaryValue
                                Image(systemName: "chevron.forward")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(.tertiary)
                            }
                            .frame(minHeight: 28)
                            .contentShape(.rect)
                        }
                        .buttonStyle(.plain)
                    }
                    if model.hasSeveralAccounts {
                        HStack { sentFrom }.frame(minHeight: 28)
                    }
                    if showsSwitch {
                        Toggle(EncryptionCopy.toggle, isOn: encryptionBinding)
                            .toggleStyle(.switch)
                            .controlSize(.small)
                            .frame(minHeight: 28)
                    }
                }
                .padding(.horizontal, Theme.Spacing.l)
                .padding(.vertical, Theme.Spacing.s)
            }
        }
        .frame(width: 300)
        .environment(\.accountID, ref.accountId)
    }
    #endif

    @ViewBuilder
    private var sentFrom: some View {
        if model.hasSeveralAccounts, let account = model.account(ref.accountId) {
            LabeledContent(AccountsCopy.sentFrom) {
                Label(account.displayTitle, systemImage: account.symbolName)
                    .foregroundStyle(account.tint)
            }
        }
    }
}

// MARK: - Devices

/// Every device a conversation's messages are encrypted for: each other person's, then mine,
/// each with its fingerprint and what I've decided about it.
struct DevicesList: View {
    let devices: EncryptionDevices
    let title: String

    @Environment(AppModel.self) private var model

    var body: some View {
        let arrangement = devices.arrangement
        Form {
            if devices.failed {
                ContentUnavailableView {
                    Label(EncryptionCopy.loadFailed, systemImage: "exclamationmark.triangle")
                } actions: {
                    Button(OnboardingCopy.tryAgain) { Task { await devices.load(model: model) } }
                }
            } else if !devices.isLoaded {
                ProgressView().frame(maxWidth: .infinity)
            } else {
                if arrangement.others.isEmpty {
                    Section {
                        Text(EncryptionCopy.summaryText(.noDevices)).foregroundStyle(.secondary)
                    }
                }
                ForEach(arrangement.others) { owner in
                    Section {
                        ForEach(owner.devices, id: \.deviceId) { identity in
                            EncryptionDeviceRow(identity: identity, devices: devices)
                        }
                    } header: {
                        Text(verbatim: ownerName(owner.owner))
                    }
                }
                Section {
                    if let mine = arrangement.thisDevice {
                        EncryptionDeviceRow(identity: mine, devices: devices, isThisDevice: true)
                    }
                    ForEach(arrangement.myOtherDevices, id: \.deviceId) { identity in
                        EncryptionDeviceRow(identity: identity, devices: devices)
                    }
                } header: {
                    Text(EncryptionCopy.myDevices)
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle(title)
        .inlineTitle()
        .errorAlert("Something Went Wrong", message: Bindable(devices).error)
    }

    /// A one-to-one chat names the other person by the conversation's name; a group by address.
    private func ownerName(_ owner: String) -> String {
        if let room = model.conversation(devices.ref), room.isDm, room.id.lowercased() == owner.lowercased() {
            return room.name
        }
        return owner
    }
}

/// The Mac's devices sheet, opened from the lock's popover.
struct DevicesSheet: View {
    let ref: ConversationRef

    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var devices: EncryptionDevices

    init(ref: ConversationRef) {
        self.ref = ref
        _devices = State(initialValue: EncryptionDevices(ref: ref))
    }

    var body: some View {
        #if os(macOS)
        MacSheet(followsForm: true) {
            MacSheetHeader(title)
            DevicesList(devices: devices, title: title)
                .macSheetForm()
                // Room for a few devices while they load, so the sheet doesn't jump.
                .frame(minHeight: 220)
        } actions: {
            Button("Done") { dismiss() }
                .sheetPrimaryAction()
        }
        .onExitCommand { dismiss() }
        .task(id: ref) { await devices.load(model: model) }
        #else
        NavigationStack {
            DevicesList(devices: devices, title: title)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done", role: .close) { dismiss() }
                    }
                }
        }
        .task(id: ref) { await devices.load(model: model) }
        #endif
    }

    private var title: String {
        guard let room = model.conversation(ref), room.isDm else { return EncryptionCopy.devices }
        return EncryptionCopy.devicesOf(firstName(name: room.name))
    }
}

/// One device: whose and which, its fingerprint in groups to compare aloud, how it stands, and
/// the decisions. A new device asks plainly; the others keep theirs in a menu.
struct EncryptionDeviceRow: View {
    let identity: EncryptionIdentity
    let devices: EncryptionDevices
    var isThisDevice = false

    @Environment(AppModel.self) private var model
    @State private var confirmingVerify = false

    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Spacing.s) {
            HStack(alignment: .firstTextBaseline, spacing: Theme.Spacing.s) {
                Text(isThisDevice ? EncryptionCopy.thisDevice : EncryptionCopy.device(identity.deviceId))
                    .font(.body.weight(.medium))
                Spacer(minLength: Theme.Spacing.s)
                if !isThisDevice {
                    status
                    if identity.trust != .needsDecision {
                        menu
                    }
                }
            }
            Fingerprint(identity.fingerprint)
            if identity.trust == .needsDecision {
                HStack(spacing: Theme.Spacing.s) {
                    Button(EncryptionCopy.accept) { decide(.undecided) }
                        .buttonStyle(.borderedProminent)
                    Button(EncryptionCopy.verifyEllipsis) { confirmingVerify = true }
                        .buttonStyle(.bordered)
                    Spacer(minLength: 0)
                    Button(EncryptionCopy.dontTrust, role: .destructive) { decide(.distrusted) }
                        .buttonStyle(.borderless)
                }
                .controlSize(.small)
                .disabled(devices.isWorking(on: identity))
            }
        }
        .padding(.vertical, Theme.Spacing.xxs)
        .animation(Theme.Motion.flip, value: identity.trust)
        .alert(EncryptionCopy.verifyTitle, isPresented: $confirmingVerify) {
            Button("Cancel", role: .cancel) {}
            Button(EncryptionCopy.verify) { decide(.verified) }
                .keyboardShortcut(.defaultAction)
        } message: {
            Text(EncryptionCopy.verifyMessage)
        }
        .sensoryFeedback(.success, trigger: identity.trust) { _, new in new == .verified }
    }

    private var status: some View {
        let (symbol, tint): (String, Color) = switch identity.trust {
        case .verified: ("checkmark.seal.fill", .green)
        case .undecided: ("seal", .secondary)
        case .distrusted: ("xmark.seal.fill", .red)
        case .needsDecision: ("exclamationmark.circle.fill", .orange)
        }
        return Label(EncryptionCopy.trust(identity.trust), systemImage: symbol)
            .font(.subheadline)
            .labelStyle(.titleAndIcon)
            .foregroundStyle(.ink(tint))
            .contentTransition(.symbolEffect(.replace))
    }

    private var menu: some View {
        Menu {
            switch identity.trust {
            case .verified:
                Button(EncryptionCopy.removeVerification) { decide(.undecided) }
                Button(EncryptionCopy.dontTrust, role: .destructive) { decide(.distrusted) }
            case .undecided:
                Button(EncryptionCopy.verifyEllipsis) { confirmingVerify = true }
                Button(EncryptionCopy.dontTrust, role: .destructive) { decide(.distrusted) }
            case .distrusted:
                Button(EncryptionCopy.trust) { decide(.undecided) }
                Button(EncryptionCopy.verifyEllipsis) { confirmingVerify = true }
            case .needsDecision:
                EmptyView()
            }
        } label: {
            Image(systemName: "ellipsis.circle")
                .accessibilityLabel(Text(EncryptionCopy.device(identity.deviceId)))
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(devices.isWorking(on: identity))
    }

    private func decide(_ trust: IdentityTrust) {
        Task { await devices.set(trust, for: identity, model: model) }
    }
}

/// A fingerprint as Conversations shows it: groups of eight, four to a line, monospaced.
struct Fingerprint: View {
    let groups: [String]
    let spoken: String

    init(_ fingerprint: String) {
        groups = EncryptionCopy.fingerprintGroups(fingerprint)
        spoken = EncryptionCopy.fingerprintSpoken(fingerprint)
    }

    var body: some View {
        let lines = stride(from: 0, to: groups.count, by: 4).map { groups[$0..<min($0 + 4, groups.count)].joined(separator: " ") }
        Text(verbatim: lines.joined(separator: "\n"))
            .font(.footnote.monospaced())
            .foregroundStyle(.secondary)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityLabel(Text(verbatim: spoken))
    }
}

// MARK: - New devices before a send

/// A message held up by devices I haven't decided on: each with Accept and Verify. Once every
/// one is decided, the sheet closes and the message goes; closed before that, it comes back to
/// the composer.
struct NewDevicesSheet: View {
    let request: ConversationModel.NewDevices
    let decided: () -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var devices: EncryptionDevices

    init(request: ConversationModel.NewDevices, ref: ConversationRef, decided: @escaping () -> Void) {
        self.request = request
        self.decided = decided
        _devices = State(initialValue: EncryptionDevices(ref: ref, identities: request.identities))
    }

    var body: some View {
        #if os(macOS)
        MacSheet(followsForm: true) {
            MacSheetHeader(EncryptionCopy.newDevices(request.identities.count))
            form.macSheetForm()
        } actions: {
            SheetCancelButton { dismiss() }
        }
        .errorAlert("Something Went Wrong", message: Bindable(devices).error)
        .onChange(of: devices.allDecided) { _, all in
            guard all else { return }
            decided()
            dismiss()
        }
        #else
        NavigationStack {
            form
                .navigationTitle(EncryptionCopy.newDevices(request.identities.count))
                .inlineTitle()
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel", role: .cancel) { dismiss() }
                    }
                }
                .errorAlert("Something Went Wrong", message: Bindable(devices).error)
        }
        .presentationDetents([.medium, .large])
        .onChange(of: devices.allDecided) { _, all in
            guard all else { return }
            decided()
            dismiss()
        }
        #endif
    }

    private var form: some View {
        Form {
            Section {
                ForEach(devices.identities, id: \.self) { identity in
                    EncryptionDeviceRow(identity: identity, devices: devices)
                }
            } footer: {
                Text(EncryptionCopy.newDevicesFooter)
            }
        }
        .formStyle(.grouped)
    }
}
