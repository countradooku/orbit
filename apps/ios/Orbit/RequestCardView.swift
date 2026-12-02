import OrbitCore
import SwiftUI

/// Every request across the computer's threads, answerable in place: the
/// app's home tab.
struct InboxView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        List {
            ConnectionSection()
            ForEach(model.inbox, id: \.card.request) { item in
                Section {
                    RequestCardView(card: item.card)
                    NavigationLink(value: ThreadRoute(id: item.card.thread)) {
                        Text("Open the thread").font(.subheadline)
                    }
                } header: {
                    HStack {
                        Text(item.threadTitle).lineLimit(1)
                        if !item.projectName.isEmpty {
                            Text("· \(item.projectName)").lineLimit(1)
                        }
                        Spacer()
                        Text(item.card.createdMs.msDate.ago())
                    }
                }
            }
            if model.inbox.isEmpty {
                ContentUnavailableView {
                    Label("Nothing waiting", systemImage: "checkmark.circle")
                } description: {
                    Text("Approvals, questions and plans from every thread show up here.")
                }
                .accessibilityIdentifier("inbox.empty")
            }
        }
        .navigationTitle("Inbox")
        .refreshable { model.reconnectNow() }
    }
}

/// An approval, a question or a plan, with the buttons the core chose. The
/// same card shows inline in the timeline and in the Inbox.
struct RequestCardView: View {
    @Environment(AppModel.self) private var model
    let card: RequestCard
    @State private var picked: Set<String> = []
    @State private var freeText = ""
    @State private var feedback = ""
    @State private var askingFeedback = false

    private var answered: Bool { !card.resolution.isEmpty }
    private var sending: Bool { model.answering.contains(card.request) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label(card.title, systemImage: icon)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(answered ? Color.secondary : Color.orange)
            if !card.path.isEmpty {
                Text(card.path).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(2)
            }
            detail
            if !answered && card.kind == .question {
                question
            }
            if answered {
                Label(card.resolution, systemImage: "checkmark")
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("request.resolution")
            } else if sending {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("Sending…").font(.footnote).foregroundStyle(.secondary)
                }
            } else {
                buttons
            }
        }
        .padding(.vertical, 4)
        .alert("Deny, and say what to do instead", isPresented: $askingFeedback) {
            TextField("Optional", text: $feedback)
            Button("Deny", role: .destructive) { model.answer(card, .deny(feedback: feedback)) }
            Button("Cancel", role: .cancel) {}
        }
    }

    private var icon: String {
        switch card.kind {
        case .command: "terminal"
        case .fileChange: "doc.badge.ellipsis"
        case .tool: "wrench.and.screwdriver"
        case .question: "questionmark.bubble"
        case .plan: "list.bullet.clipboard"
        }
    }

    @ViewBuilder private var detail: some View {
        if !card.detail.isEmpty {
            switch card.kind {
            case .plan:
                MarkdownView(blocks: parseMarkdown(text: card.detail))
            case .question:
                Text(card.detail).font(.body)
            case .fileChange:
                CodeBlockView(language: "diff", code: card.detail, tokens: highlight(code: card.detail, language: "diff"))
            default:
                Text(card.detail)
                    .font(.callout.monospaced())
                    .padding(8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color(.tertiarySystemFill), in: RoundedRectangle(cornerRadius: 8))
                    .lineLimit(12)
            }
        }
    }

    @ViewBuilder private var question: some View {
        if !card.options.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(card.options, id: \.label) { option in
                    Button {
                        if card.multiSelect {
                            if picked.contains(option.label) { picked.remove(option.label) } else { picked.insert(option.label) }
                        } else {
                            model.answer(card, .text(text: option.label))
                        }
                    } label: {
                        HStack(alignment: .top) {
                            if card.multiSelect {
                                Image(systemName: picked.contains(option.label) ? "checkmark.square.fill" : "square")
                            }
                            VStack(alignment: .leading, spacing: 2) {
                                Text(option.label).font(.body.weight(.medium))
                                if !option.description.isEmpty {
                                    Text(option.description).font(.caption).foregroundStyle(.secondary)
                                }
                            }
                            Spacer()
                        }
                        .padding(8)
                        .background(Color(.tertiarySystemFill), in: RoundedRectangle(cornerRadius: 8))
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(picked.contains(option.label) ? .isSelected : [])
                }
                if card.multiSelect {
                    Button("Send \(picked.count) chosen") {
                        let chosen = card.options.map(\.label).filter { picked.contains($0) }
                        model.answer(card, .text(text: chosen.joined(separator: "\n")))
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(picked.isEmpty)
                }
            }
        }
        HStack {
            TextField("Or type an answer", text: $freeText, axis: .vertical)
                .textFieldStyle(.roundedBorder)
                .accessibilityIdentifier("request.answer")
            Button("Send") { model.answer(card, .text(text: freeText)) }
                .disabled(freeText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
    }

    /// In a row when they fit, stacked otherwise (narrow phones, large
    /// Dynamic Type), never wrapped mid-label.
    @ViewBuilder private var buttons: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) { buttonList }
            VStack(alignment: .leading, spacing: 8) { buttonList }
        }
    }

    @ViewBuilder private var buttonList: some View {
        Group {
            ForEach(Array(card.choices.enumerated()), id: \.offset) { _, choice in
                choiceButton(choice).lineLimit(1).fixedSize()
            }
            if !card.more.isEmpty {
                Menu {
                    ForEach(Array(card.more.enumerated()), id: \.offset) { _, choice in
                        Button(choice.label) { send(choice) }
                    }
                } label: {
                    Image(systemName: "ellipsis.circle").imageScale(.large)
                }
                .accessibilityLabel("More answers")
            }
        }
    }

    @ViewBuilder private func choiceButton(_ choice: RequestChoiceRow) -> some View {
        let button = Button(choice.label) { send(choice) }
            .accessibilityIdentifier("request.\(choice.label)")
        switch choice.tone {
        case .allow, .allowForSession, .allowAlways:
            if choice.tone == .allow {
                button.buttonStyle(.borderedProminent)
            } else {
                button.buttonStyle(.bordered)
            }
        case .deny, .cancel:
            button.buttonStyle(.bordered).tint(.red)
                .simultaneousGesture(LongPressGesture().onEnded { _ in
                    if case .deny = choice.answer { askingFeedback = true }
                })
        case .other:
            button.buttonStyle(.bordered)
        }
    }

    private func send(_ choice: RequestChoiceRow) {
        model.answer(card, choice.answer)
    }
}
