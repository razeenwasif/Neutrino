import NeutrinoKit
import Observation
import SwiftUI
import UserNotifications

/// Shared with the notification extension: where the pairing and the token live.
enum Shared {
    static let appGroup = "group.dev.neutrino"
    static let keychainGroup: String? = {
        guard let value = Bundle.main.object(forInfoDictionaryKey: "NeutrinoKeychainGroup") as? String,
              !value.isEmpty,
              !value.contains("$(") else {
            return nil
        }
        return value
    }()

    static func configure() {
        ServerStore.shared = (appGroup, keychainGroup)
    }
}

enum PhoneTab: String, Hashable, CaseIterable {
    case inbox
    case repos
    case ci
    case server
}

struct RunRef: Hashable, Identifiable {
    var repo: String
    var id: Int64
}

struct PullRef: Hashable, Identifiable {
    var repo: String
    var number: UInt32
    var id: String { "\(repo)#\(number)" }
}

struct CommitRef: Hashable, Identifiable {
    var repo: String
    var sha: String
    var id: String { "\(repo):\(sha)" }
}

struct DirRef: Hashable, Identifiable {
    var repo: String
    var rev: String?
    var path: String
    var id: String { "\(repo):\(rev ?? ""):\(path)" }
}

struct FileRef: Hashable, Identifiable {
    var repo: String
    var rev: String?
    var path: String
    var id: String { "\(repo):\(rev ?? ""):\(path)" }
}

/// Everything the phone shows, from the paired server.
@MainActor @Observable
final class PhoneModel {
    enum Status: Equatable {
        case unpaired
        case loading
        case online
        case offline(String)
    }

    var link: ServerLink? = ServerStore.load()
    var status: Status = .unpaired
    var selectedTab: PhoneTab = .inbox

    var inbox = Inbox()
    var repos: [Repo] = []
    var engineInfo: EngineInfo?
    var ciInfo: CiInfo?
    var vaultInfo: VaultInfo?

    var notice: String?
    var busy: String?

    /// Deep-link / notification navigation targets.
    var openRun: RunRef?
    var openPull: PullRef?
    var openRepo: String?

    // Pinned repositories saved per device in the app group defaults.
    var pinnedRepos: [String] = UserDefaults(suiteName: Shared.appGroup)?.stringArray(forKey: "pinnedRepos") ?? []

    // Notification switches, kept with the pairing.
    var notifyApprovals: Bool {
        get { UserDefaults(suiteName: Shared.appGroup)?.object(forKey: "notifyApprovals") as? Bool ?? true }
        set { UserDefaults(suiteName: Shared.appGroup)?.set(newValue, forKey: "notifyApprovals"); Task { await registerPush() } }
    }

    var notifyFailures: Bool {
        get { UserDefaults(suiteName: Shared.appGroup)?.object(forKey: "notifyFailures") as? Bool ?? true }
        set { UserDefaults(suiteName: Shared.appGroup)?.set(newValue, forKey: "notifyFailures"); Task { await registerPush() } }
    }

    var pushToken: String?
    var pushError: String?

    var service: ServerService? { link.map(ServerService.init(link:)) }
    var signsApprovals: Bool { DeviceKey.exists }

    func isPinned(_ repoID: String) -> Bool {
        pinnedRepos.contains(repoID)
    }

    func togglePin(_ repoID: String) {
        if let idx = pinnedRepos.firstIndex(of: repoID) {
            pinnedRepos.remove(at: idx)
        } else {
            pinnedRepos.append(repoID)
        }
        UserDefaults(suiteName: Shared.appGroup)?.set(pinnedRepos, forKey: "pinnedRepos")
    }

    func start() async {
        status = link == nil ? .unpaired : .loading
        await refresh()
    }

    func refresh() async {
        guard let service else {
            status = .unpaired
            publishWidgetSnapshot()
            return
        }
        do {
            inbox = try await service.inbox()
            status = .online
        } catch {
            status = .offline(error.localizedDescription)
        }
        publishWidgetSnapshot()

        // Best-effort secondary telemetry so partial failures don't flip offline.
        async let reposTask: [Repo]? = try? service.repos()
        async let engineTask: EngineInfo? = try? service.engineInfo()
        async let ciTask: CiInfo? = try? service.ciInfo()
        async let vaultTask: VaultInfo? = try? service.vaultInfo()

        let (fetchedRepos, fetchedEngine, fetchedCi, fetchedVault) = await (reposTask, engineTask, ciTask, vaultTask)
        if let fetchedRepos { repos = fetchedRepos }
        if let fetchedEngine { engineInfo = fetchedEngine }
        if let fetchedCi { ciInfo = fetchedCi }
        if let fetchedVault { vaultInfo = fetchedVault }
    }

    private func publishWidgetSnapshot() {
        NeutrinoWidgetStore.save(
            NeutrinoWidgetSnapshot.fromInbox(inbox, serverName: link?.name, online: status == .online)
        )
    }

    func handleURL(_ url: URL) {
        guard url.scheme == "neutrino" else { return }
        let host = url.host ?? ""
        let segments = url.pathComponents.dropFirst().map { $0 }
        switch host {
        case "pull":
            if segments.count >= 2, let number = UInt32(segments[1]) {
                selectedTab = .inbox
                openPull = PullRef(repo: segments[0], number: number)
            }
        case "run":
            if segments.count >= 2, let id = Int64(segments[1]) {
                selectedTab = .inbox
                openRun = RunRef(repo: segments[0], id: id)
            }
        case "repos":
            selectedTab = .repos
            Task { await refresh() }
        case "repo":
            if let id = segments.first, !id.isEmpty {
                selectedTab = .repos
                openRepo = id
            }
        case "runs":
            selectedTab = .ci
            Task { await refresh() }
        case "inbox", "pulls", "changes":
            selectedTab = .inbox
            Task { await refresh() }
        default:
            break
        }
    }

    // MARK: Pairing

    /// Pair, then give the server this phone's signing key.
    func pair(target: ServerTarget, fingerprint: String, code: String) async throws {
        let device = UIDevice.current.name
        let link = try await Pairing.pair(target, fingerprint: fingerprint, code: code.trimmingCharacters(in: .whitespaces), device: device, sshHost: "")
        self.link = link
        let service = ServerService(link: link)
        do {
            let key = try DeviceKey.create()
            try await service.registerKey(publicKey: key)
        } catch {
            notice = "Paired, but the signing key didn't register: \(error.localizedDescription). Approvals will be refused until you pair again."
        }
        await refresh()
        await askForNotifications()
    }

    func unpair() {
        ServerStore.forget()
        link = nil
        inbox = Inbox()
        repos = []
        engineInfo = nil
        ciInfo = nil
        vaultInfo = nil
        openRun = nil
        openPull = nil
        openRepo = nil
        selectedTab = .inbox
        status = .unpaired
        publishWidgetSnapshot()
    }

    // MARK: Actions (signed)

    private func act(_ what: String, reason: String, _ request: Request) async -> Response? {
        guard let service, busy == nil else { return nil }
        busy = what
        defer { busy = nil }
        do {
            let r = try await service.signed(request, reason: reason)
            await refresh()
            return r
        } catch DeviceKeyError.cancelled {
            return nil
        } catch {
            notice = error.localizedDescription
            return nil
        }
    }

    func approve(_ w: Waiting, _ yes: Bool) async {
        _ = await act(yes ? "Approving" : "Turning down",
                      reason: yes ? "Approve deploying \(w.jobName) to \(w.environment ?? "its environment")" : "Turn down \(w.jobName)",
                      .approveJob(repo: w.repo, job: w.job, approve: yes))
    }

    func approve(repo: String, job: RunJob, _ yes: Bool) async -> RunDetail? {
        let r = await act(yes ? "Approving" : "Turning down", reason: yes ? "Approve deploying \(job.name)" : "Turn down \(job.name)",
                          .approveJob(repo: repo, job: job.id, approve: yes))
        if case let .run(d)? = r { return d }
        return nil
    }

    func cancel(repo: String, run: Run) async -> RunDetail? {
        let r = await act("Cancelling", reason: "Cancel \(run.name) run \(run.number)", .cancelRun(repo: repo, id: run.id))
        if case let .run(d)? = r { return d }
        return nil
    }

    func merge(_ p: PullRequest, strategy: MergeStrategy, deleteSource: Bool) async -> Bool {
        let r = await act("Merging", reason: "Merge #\(p.number) \(p.title) into \(p.target)",
                          .mergePull(repo: p.repo, number: p.number, strategy: strategy, message: nil, deleteSource: deleteSource))
        if case .merged? = r { return true }
        return false
    }

    func revealSecret(scope: VaultScope, name: String, reason: String? = nil) async -> SecretRevealed? {
        let prompt = reason?.trimmingCharacters(in: .whitespacesAndNewlines)
        let why = (prompt?.isEmpty == false ? prompt! : nil) ?? "Reveal secret \(name)"
        let r = await act("Revealing", reason: why, .revealSecret(scope: scope, name: name, reason: prompt))
        if case let .secretRevealed(revealed)? = r { return revealed }
        return nil
    }

    // MARK: Actions (unsigned server operations)

    private func perform<T>(_ what: String, _ work: () async throws -> T) async -> T? {
        guard busy == nil else { return nil }
        busy = what
        defer { busy = nil }
        do {
            let result = try await work()
            await refresh()
            return result
        } catch {
            notice = error.localizedDescription
            return nil
        }
    }

    func rerun(repo: String, run: Run) async -> RunDetail? {
        guard let service else { return nil }
        return await perform("Rerunning") { try await service.rerun(repo: repo, id: run.id) }
    }

    func dispatch(repo: String, workflow: String, branch: String) async -> RunDetail? {
        guard let service else { return nil }
        return await perform("Starting run") { try await service.dispatch(repo: repo, workflow: workflow, branch: branch) }
    }

    func createHosted(name: String, description: String?) async -> Repo? {
        guard let service else { return nil }
        return await perform("Creating repository") { try await service.createHosted(name: name, description: description) }
    }

    func deleteHosted(repo: String) async -> Bool {
        guard let service else { return false }
        let ok: Bool? = await perform("Deleting repository") {
            try await service.deleteHosted(repo: repo)
            return true
        }
        return ok ?? false
    }

    func createPull(repo: String, title: String, body: String, source: String, target: String) async -> PullDetail? {
        guard let service else { return nil }
        return await perform("Opening PR") {
            try await service.createPull(repo: repo, title: title, body: body, source: source, target: target)
        }
    }

    func updatePull(repo: String, number: UInt32, title: String? = nil, body: String? = nil, state: PullState? = nil) async -> PullDetail? {
        guard let service else { return nil }
        return await perform("Updating PR") {
            try await service.updatePull(repo: repo, number: number, title: title, body: body, state: state)
        }
    }

    func addNote(repo: String, number: UInt32, path: String, side: Side, line: UInt32, text: String) async -> PullDetail? {
        guard let service else { return nil }
        return await perform("Adding note") {
            try await service.addNote(repo: repo, number: number, path: path, side: side, line: line, text: text)
        }
    }

    func resolveNote(repo: String, number: UInt32, note: Int64, resolved: Bool) async -> PullDetail? {
        guard let service else { return nil }
        return await perform(resolved ? "Resolving note" : "Reopening note") {
            try await service.resolveNote(repo: repo, number: number, note: note, resolved: resolved)
        }
    }

    func syncStack(repo: String, pull: UInt32) async -> StackSyncReport? {
        guard let service else { return nil }
        return await perform("Syncing stack") {
            try await service.syncStack(repo: repo, pull: pull)
        }
    }

    // MARK: Notifications

    func askForNotifications() async {
        let center = UNUserNotificationCenter.current()
        let granted = (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) ?? false
        if granted { UIApplication.shared.registerForRemoteNotifications() }
    }

    func gotPushToken(_ token: Data) async {
        pushToken = token.map { String(format: "%02x", $0) }.joined()
        await registerPush()
    }

    func registerPush() async {
        guard let service, let pushToken else { return }
        var events: [String] = []
        if notifyApprovals { events.append("approvals") }
        if notifyFailures { events.append("failures") }
        #if DEBUG
        let sandbox = true
        #else
        let sandbox = false
        #endif
        do {
            try await service.registerPush(token: events.isEmpty ? nil : pushToken, sandbox: sandbox, events: events)
            pushError = nil
        } catch {
            pushError = error.localizedDescription
        }
    }

    /// A tapped notification: open what it was about.
    func open(notification id: String) async {
        guard let service, let n = try? await service.notification(id: id) else { return }
        selectedTab = .inbox
        if let run = n.run { openRun = RunRef(repo: n.repo, id: run) }
        if let pull = n.pull, n.run == nil { openPull = PullRef(repo: n.repo, number: pull) }
    }
}
