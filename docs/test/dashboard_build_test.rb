require "test_helper"

# The dashboard's pages and CSS are committed and compiled into the Parcela binary.
class DashboardBuildTest < ActiveSupport::TestCase
  ROOT = Rails.root.join("..")

  test "the committed dashboard matches its sources" do
    Dir.mktmpdir do |dir|
      assert system({ "DASHBOARD_OUT" => dir }, ROOT.join("scripts/build-dashboard").to_s)
      %w[index.html logs.html login.html worktree.html ui.css].each do |file|
        assert_equal ROOT.join("src/proxy/dashboard", file).read, File.read(File.join(dir, file)), "Run scripts/build-dashboard"
      end
    end
  end
end
