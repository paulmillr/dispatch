import DispatchWire
import Foundation

extension SSHMaster {
  /// ssh.open's params for this authenticated master: its no-dial ssh options (what `arguments(command:)` puts before
  /// its command) and the bundled helpers the host's is installed from.
  var helper: Api.SshOpenParams {
    let options = arguments(command: "").prefix { $0 != "-T" }
    return Api.SshOpenParams(destination: destination, transport: .openssh(.init(command: [executable] + options)), payload: AppHelper.payload)
  }
}
