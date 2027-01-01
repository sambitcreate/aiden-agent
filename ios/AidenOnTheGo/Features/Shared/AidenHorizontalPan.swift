import SwiftUI

/// A sideways drag along a track: the dock, a slider. UIKit's own pan, so it
/// stays clear of vertical scrolls, button taps and the accessibility buttons
/// SwiftUI makes from a gesture. It begins only when the finger moves more
/// sideways than up or down, and never beside another recogniser.
///
/// Locations are in `space`, which the track names with `.coordinateSpace(_:)`.
/// Velocities are in points a second, positive to the right. A drag the system
/// takes away reports `onCancelled`, never `onEnded`.
struct AidenHorizontalPan: UIGestureRecognizerRepresentable {
    let space: NamedCoordinateSpace
    /// A finger came down, before it is known to drag: where, or nil as it
    /// leaves, after `onEnded` or `onCancelled` when it did drag.
    var onPress: ((_ location: CGPoint?) -> Void)?
    let onChanged: (_ location: CGPoint, _ velocityX: CGFloat) -> Void
    let onEnded: (_ velocityX: CGFloat) -> Void
    let onCancelled: () -> Void

    final class Recognizer: UIPanGestureRecognizer {
        var onPress: ((_ isDown: Bool) -> Void)?
        private var isDown = false

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            super.touchesBegan(touches, with: event)
            guard !isDown else { return }
            isDown = true
            onPress?(true)
        }

        override func reset() {
            super.reset()
            guard isDown else { return }
            isDown = false
            onPress?(false)
        }
    }

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        let converter: CoordinateSpaceConverter
        init(converter: CoordinateSpaceConverter) { self.converter = converter }

        func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            guard let pan = gestureRecognizer as? UIPanGestureRecognizer else { return false }
            return AidenHorizontalPan.shouldBegin(velocity: pan.velocity(in: pan.view))
        }

        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            false
        }
    }

    nonisolated static func shouldBegin(velocity: CGPoint) -> Bool {
        abs(velocity.x) > abs(velocity.y)
    }

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
        Coordinator(converter: converter)
    }

    func makeUIGestureRecognizer(context: Context) -> Recognizer {
        let recognizer = Recognizer()
        recognizer.maximumNumberOfTouches = 1
        recognizer.cancelsTouchesInView = true
        recognizer.delegate = context.coordinator
        listen(recognizer, context: context)
        return recognizer
    }

    func updateUIGestureRecognizer(_ recognizer: Recognizer, context: Context) {
        listen(recognizer, context: context)
    }

    private func listen(_ recognizer: Recognizer, context: Context) {
        guard let onPress else { return }
        let converter = context.coordinator.converter
        recognizer.onPress = { isDown in onPress(isDown ? converter.location(in: space) : nil) }
    }

    func handleUIGestureRecognizerAction(_ recognizer: Recognizer, context: Context) {
        let velocityX = recognizer.velocity(in: recognizer.view).x
        switch recognizer.state {
        case .began, .changed:
            onChanged(context.converter.location(in: space), velocityX)
        case .ended:
            onEnded(velocityX)
        case .cancelled, .failed:
            onCancelled()
        default:
            break
        }
    }
}
