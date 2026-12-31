class KiteSpace < Formula
  desc "Git-compatible open standard and Rust engine for isolated agentic workspaces and atomic landing"
  homepage "https://github.com/matiasts4/kite-space"
  version "0.2.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/matiasts4/kite-space/releases/download/v#{version}/kite-space-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_DARWIN_ARM64_SHA256"
    else
      url "https://github.com/matiasts4/kite-space/releases/download/v#{version}/kite-space-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_DARWIN_X64_SHA256"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/matiasts4/kite-space/releases/download/v#{version}/kite-space-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_LINUX_ARM64_SHA256"
    else
      url "https://github.com/matiasts4/kite-space/releases/download/v#{version}/kite-space-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_LINUX_X64_SHA256"
    end
  end

  def install
    bin.install "kite-space"
  end

  test do
    assert_match "kite-space", shell_output("#{bin}/kite-space --version")
  end
end
