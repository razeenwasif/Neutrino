import NeutrinoKit
import SwiftUI
import UIKit

/// Encrypted secrets (revealed with Face ID), workflow variables, and deploy environments.
struct PhoneVaultView: View {
    enum ScopeChoice: Hashable {
        case repo
        case everyRepo
        case environment(String)
    }

    @Environment(PhoneModel.self) private var model
    /// `nil` edits the global ("Every repository") scope.
    var repo: String?

    @State private var choice: ScopeChoice
    @State private var secrets: [SecretInfo] = []
    @State private var variables: [Variable] = []
    @State private var environments: [DeployEnvironment] = []
    @State private var revealed: SecretRevealed?
    @State private var error: String?

    @State private var addingSecret = false
    @State private var addingVariable = false
    @State private var addingEnv = false

    init(repo: String?) {
        self.repo = repo
        _choice = State(initialValue: repo == nil ? .everyRepo : .repo)
    }

    private var activeScope: VaultScope {
        switch choice {
        case .repo: VaultScope(repo: repo, environment: nil)
        case .everyRepo: VaultScope(repo: nil, environment: nil)
        case let .environment(env): VaultScope(repo: repo, environment: env)
        }
    }

    var body: some View {
        List {
            if model.vaultInfo?.setUp == false {
                Section {
                    Label("Run `ntr vault setup` on the server to seal secrets. Variables work without it.", systemImage: "lock.trianglebadge.exclamationmark")
                        .font(.footnote)
                        .foregroundStyle(N.warn)
                }
            }

            if let repo {
                Section("Scope") {
                    Picker("Scope", selection: $choice) {
                        Text(repo).tag(ScopeChoice.repo)
                        Text("Every repository").tag(ScopeChoice.everyRepo)
                        ForEach(environments) { env in
                            Text("\(repo) · \(env.name)").tag(ScopeChoice.environment(env.name))
                        }
                    }
                }
            }

            if let error {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(N.danger)
                }
            }

            Section {
                if secrets.isEmpty {
                    Text("No secrets in \(activeScope.label).")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(secrets) { s in
                        HStack(spacing: 10) {
                            VStack(alignment: .leading, spacing: 2) {
                                HStack(spacing: 6) {
                                    Text(s.name)
                                        .font(N.mono(13.5, weight: .semibold))
                                        .foregroundStyle(N.text)
                                    if s.kind == .jitToken {
                                        PhoneBadge(text: "JIT", color: N.amber)
                                    }
                                }
                                Text("Updated \(Format.ago(s.updatedAt))")
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button {
                                Task {
                                    if let r = await model.revealSecret(scope: activeScope, name: s.name) {
                                        revealed = r
                                    }
                                }
                            } label: {
                                Label("Reveal", systemImage: "faceid")
                                    .font(.caption.weight(.semibold))
                            }
                            .buttonStyle(.bordered)
                            .disabled(model.busy != nil)
                        }
                        .swipeActions(edge: .trailing) {
                            Button(role: .destructive) {
                                Task { await deleteSecret(s.name) }
                            } label: {
                                Label("Delete", systemImage: "trash")
                            }
                        }
                    }
                }
            } header: {
                HStack {
                    Text("Secrets")
                    Spacer()
                    Button {
                        addingSecret = true
                    } label: {
                        Image(systemName: "plus")
                    }
                    .disabled(model.vaultInfo?.setUp == false)
                }
            }

            Section {
                if variables.isEmpty {
                    Text("No variables in \(activeScope.label).")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(variables) { v in
                        VStack(alignment: .leading, spacing: 3) {
                            Text(v.name)
                                .font(N.mono(13, weight: .semibold))
                                .foregroundStyle(N.sky)
                            Text(v.value)
                                .font(N.mono(12))
                                .foregroundStyle(N.body)
                                .lineLimit(2)
                        }
                        .padding(.vertical, 2)
                        .swipeActions(edge: .trailing) {
                            Button(role: .destructive) {
                                Task { await deleteVariable(v.name) }
                            } label: {
                                Label("Delete", systemImage: "trash")
                            }
                        }
                    }
                }
            } header: {
                HStack {
                    Text("Variables")
                    Spacer()
                    Button {
                        addingVariable = true
                    } label: {
                        Image(systemName: "plus")
                    }
                }
            }

            if let repo {
                Section {
                    if environments.isEmpty {
                        Text("No deployment environments on \(repo).")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(environments) { env in
                            VStack(alignment: .leading, spacing: 3) {
                                HStack {
                                    Text(env.name)
                                        .font(.subheadline.weight(.semibold))
                                    Spacer()
                                    if env.requireApproval {
                                        PhoneBadge(text: "Approval", color: N.amber)
                                    }
                                }
                                if !env.branches.isEmpty {
                                    Text("Branches: \(env.branches.joined(separator: ", "))")
                                        .font(N.mono(11))
                                        .foregroundStyle(.secondary)
                                }
                            }
                            .padding(.vertical, 2)
                            .swipeActions(edge: .trailing) {
                                Button(role: .destructive) {
                                    Task { await deleteEnvironment(env.name) }
                                } label: {
                                    Label("Delete", systemImage: "trash")
                                }
                            }
                        }
                    }
                } header: {
                    HStack {
                        Text("Environments")
                        Spacer()
                        Button {
                            addingEnv = true
                        } label: {
                            Image(systemName: "plus")
                        }
                    }
                }
            }
        }
        .navigationTitle(repo.map { "\($0) Vault" } ?? "Global Vault")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task(id: choice) { await load() }
        .sheet(item: Binding(
            get: { revealed.map { RevealedBox(revealed: $0) } },
            set: { if $0 == nil { revealed = nil } }
        )) { box in
            RevealedSecretSheet(item: box.revealed)
        }
        .sheet(isPresented: $addingSecret) {
            AddSecretSheet(scope: activeScope) { secrets = $0 }
        }
        .sheet(isPresented: $addingVariable) {
            AddVariableSheet(scope: activeScope) { variables = $0 }
        }
        .sheet(isPresented: $addingEnv) {
            if let repo {
                AddEnvironmentSheet(repo: repo) { environments = $0 }
            }
        }
    }

    private func load() async {
        guard let service = model.service else { return }
        do {
            async let secTask = service.secrets(scope: activeScope)
            async let varTask = service.variables(scope: activeScope)
            async let envTask: [DeployEnvironment] = repo != nil ? ((try? await service.environments(repo: repo!)) ?? []) : []
            secrets = try await secTask
            variables = try await varTask
            environments = await envTask
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func deleteSecret(_ name: String) async {
        guard let service = model.service else { return }
        do { secrets = try await service.deleteSecret(scope: activeScope, name: name) }
        catch { self.error = error.localizedDescription }
    }

    private func deleteVariable(_ name: String) async {
        guard let service = model.service else { return }
        do { variables = try await service.deleteVariable(scope: activeScope, name: name) }
        catch { self.error = error.localizedDescription }
    }

    private func deleteEnvironment(_ name: String) async {
        guard let repo, let service = model.service else { return }
        do { environments = try await service.deleteEnvironment(repo: repo, name: name) }
        catch { self.error = error.localizedDescription }
    }
}

private struct RevealedBox: Identifiable {
    var revealed: SecretRevealed
    var id: String { "\(revealed.scope.label):\(revealed.name):\(revealed.expiresAt ?? 0)" }
}

private struct RevealedSecretSheet: View {
    @Environment(\.dismiss) private var dismiss
    var item: SecretRevealed
    @State private var copied = false

    var body: some View {
        NavigationStack {
            Form {
                Section(item.scope.label) {
                    LabeledContent("Name", value: item.name)
                        .font(N.mono(13))
                    Text(item.value)
                        .font(N.mono(13))
                        .textSelection(.enabled)
                    Button {
                        UIPasteboard.general.string = item.value
                        copied = true
                    } label: {
                        Label(copied ? "Copied" : "Copy Value", systemImage: copied ? "checkmark" : "doc.on.doc")
                    }
                }
                if let exp = item.expiresAt {
                    Section {
                        LabeledContent("Expires", value: Format.full(exp))
                    }
                }
            }
            .navigationTitle("Revealed Secret")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
            }
        }
    }
}

private struct AddSecretSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var scope: VaultScope
    var onSave: ([SecretInfo]) -> Void

    @State private var name = ""
    @State private var value = ""
    @State private var saving = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section(scope.label) {
                    TextField("NAME (e.g. NPM_TOKEN)", text: $name)
                        .textInputAutocapitalization(.characters)
                        .autocorrectionDisabled()
                    SecureField("Value", text: $value)
                }
                if let error {
                    Section { Text(error).font(.footnote).foregroundStyle(N.danger) }
                }
                Section {
                    Button(saving ? "Saving…" : "Save Secret") {
                        Task { await save() }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || value.isEmpty || saving)
                }
            }
            .navigationTitle("New Secret")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
    }

    private func save() async {
        guard let service = model.service else { return }
        saving = true
        defer { saving = false }
        do {
            let list = try await service.setSecret(
                scope: scope,
                name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                value: value,
                kind: .standard,
                ttlSeconds: nil
            )
            onSave(list)
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct AddVariableSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var scope: VaultScope
    var onSave: ([Variable]) -> Void

    @State private var name = ""
    @State private var value = ""
    @State private var saving = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section(scope.label) {
                    TextField("NAME", text: $name)
                        .textInputAutocapitalization(.characters)
                        .autocorrectionDisabled()
                    TextField("Value", text: $value, axis: .vertical)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }
                if let error {
                    Section { Text(error).font(.footnote).foregroundStyle(N.danger) }
                }
                Section {
                    Button(saving ? "Saving…" : "Save Variable") {
                        Task { await save() }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || saving)
                }
            }
            .navigationTitle("New Variable")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
    }

    private func save() async {
        guard let service = model.service else { return }
        saving = true
        defer { saving = false }
        do {
            let list = try await service.setVariable(
                scope: scope,
                name: name.trimmingCharacters(in: .whitespacesAndNewlines),
                value: value
            )
            onSave(list)
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}

private struct AddEnvironmentSheet: View {
    @Environment(PhoneModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var repo: String
    var onSave: ([DeployEnvironment]) -> Void

    @State private var name = ""
    @State private var requireApproval = true
    @State private var branchesText = "main"
    @State private var saving = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Form {
                Section(repo) {
                    TextField("Environment name (e.g. production)", text: $name)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                    Toggle("Require Face ID approval", isOn: $requireApproval)
                    TextField("Allowed branches (comma-separated)", text: $branchesText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }
                if let error {
                    Section { Text(error).font(.footnote).foregroundStyle(N.danger) }
                }
                Section {
                    Button(saving ? "Saving…" : "Save Environment") {
                        Task { await save() }
                    }
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || saving)
                }
            }
            .navigationTitle("New Environment")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
            }
        }
    }

    private func save() async {
        guard let service = model.service else { return }
        saving = true
        defer { saving = false }
        let branches = branchesText
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let env = DeployEnvironment(
            repo: repo,
            name: name.trimmingCharacters(in: .whitespacesAndNewlines),
            requireApproval: requireApproval,
            branches: branches
        )
        do {
            let list = try await service.setEnvironment(env)
            onSave(list)
            dismiss()
        } catch {
            self.error = error.localizedDescription
        }
    }
}
