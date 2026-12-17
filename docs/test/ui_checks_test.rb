require "test_helper"
require "lostcoords/ui/test/checks_assertions"

class UiChecksTest < ActiveSupport::TestCase
  include Lostcoords::Ui::Test::ChecksAssertions

  test "the site follows the installed UI kit" do
    assert_lc_checks(root: Rails.root)
  end
end
