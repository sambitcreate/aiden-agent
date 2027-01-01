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
    let onChanged: (_ location: CGPoint, _ velocityX: CGFloat) -> Void
    let onEnded: (_ velocityX: CGFloat) -> Void
    let onCancelled: () -> Void

    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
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
        Coordinator()
    }

    func makeUIGestureRecognizer(context: Context) -> UIPanGestureRecognizer {
        let recognizer = UIPanGestureRecognizer()
        recognizer.maximumNumberOfTouches = 1
        recognizer.cancelsTouchesInView = true
        recognizer.delegate = context.coordinator
        return recognizer
    }

    func handleUIGestureRecognizerAction(_ recognizer: UIPanGestureRecognizer, context: Context) {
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
