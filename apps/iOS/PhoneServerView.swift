import NeutrinoKit
import SwiftUI

/// Tab 4: Paired server health, signing status, global Vault & Variables, push settings, and unpair.
struct PhoneServerView: View {
    @Environment(PhoneModel.self) private var model
    @State private var confirmUnpair = false

    var body: some View {
        @Bindable var model = model
        NavigationStack {
            Form {
                if let link = model.link {
                    Section("Connection") {
                        HStack {
                            PhoneStatusDot(
                                color: model.status == .online ? N.mint : N.amber,
                                size: 8,
                                pulse: model.status == .online
                            )
                            Text(link.name)
                                .font(.headline)
                            Spacer()
                            PhoneBadge(
                                text: model.status == .online ? "Online" : "Offline",
                                color: model.status == .online ? N.mint : N.amber
                            )
                        }
                        LabeledContent("Fingerprint", value: link.shortFingerprint)
                            .font(N.mono(13))
                        LabeledContent("Approvals", value: model.signsApprovals ? "Signed with Face ID" : "Not signed")
                    }
                }

                if let engine = model.engineInfo {
                    Section("Daemon") {
                        LabeledContent("Version", value: engine.version)
                        LabeledContent("Role", value: engine.role)
                        LabeledContent("Repositories", value: "\(engine.repos)")
                        LabeledContent("Protocol", value: "v\(engine.protocol)")
                    }
                }

                Section("Vault & Configuration") {
                    NavigationLink {
                        PhoneVaultView(repo: nil)
                    } label: {
                        HStack {
                            Label("Global Secrets & Variables", systemImage: "key.fill")
                            Spacer()
                            if let vault = model.vaultInfo {
                                PhoneBadge(
                                    text: vault.setUp ? "Ready" : "Not set up",
                                    color: vault.setUp ? N.mint : N.amber
                                )
                            }
                        }
                    }
                }

                Section {
                    Toggle("Deploys waiting for approval", isOn: $model.notifyApprovals)
                    Toggle("Failed runs", isOn: $model.notifyFailures)
                    if let e = model.pushError {
                        Text(e).font(.footnote).foregroundStyle(N.danger)
                    }
                } header: {
                    Text("Notifications")
                } footer: {
                    Text("Apple's push service carries only an id and \"Something needs you\"; this phone fetches the real text from your server (`ntr notify setup`).")
                }

                Section {
                    Button("Unpair", role: .destructive) { confirmUnpair = true }
                } footer: {
                    Text("To cut this phone off from the server itself, revoke it there with `ntr devices revoke`.")
                }
            }
            .navigationTitle("Server")
            .refreshable { await model.refresh() }
            .confirmationDialog("Unpair from \(model.link?.name ?? "the server")?", isPresented: $confirmUnpair, titleVisibility: .visible) {
                Button("Unpair", role: .destructive) {
                    model.unpair()
                }
            }
        }
    }
}
